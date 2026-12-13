//! What a computer is made of, for whoever is connected to it. Leaves out
//! anything that identifies the machine or its user, such as serial numbers,
//! account names and installed software.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Specs {
    pub maker: String,
    pub model: String,
    pub processor: String,
    pub threads: u32,
    /// In bytes, like the sizes of the disks.
    pub memory: u64,
    pub graphics: Vec<String>,
    pub disks: Vec<Disk>,
    pub system: String,
    pub screens: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Disk {
    pub name: String,
    pub size: u64,
    pub free: u64,
}

const MAX_ITEMS: usize = 12;

fn tidy(text: &mut String) {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    *text = words.join(" ").chars().take(120).collect();
}

impl Specs {
    /// Takes time to ask the system, so not for the thread of the interface.
    pub fn of_this_computer() -> Self {
        let mut specs = system::specs();
        specs.threads = std::thread::available_parallelism().map_or(0, |n| n.get() as u32);
        for text in [&mut specs.maker, &mut specs.model] {
            // What boards say whose maker left the field alone.
            let lower = text.to_lowercase();
            let empty = ["o.e.m", "system manufacturer", "system product", "default"];
            if empty.iter().any(|word| lower.contains(word)) {
                text.clear();
            }
        }
        specs.tidied()
    }

    /// Safe to show, whoever sent it.
    pub fn tidied(mut self) -> Self {
        for text in [
            &mut self.maker,
            &mut self.model,
            &mut self.processor,
            &mut self.system,
        ] {
            tidy(text);
        }
        for list in [&mut self.graphics, &mut self.screens] {
            list.truncate(MAX_ITEMS);
            list.iter_mut().for_each(tidy);
        }
        self.disks.truncate(MAX_ITEMS);
        for disk in &mut self.disks {
            tidy(&mut disk.name);
            disk.free = disk.free.min(disk.size);
        }
        self
    }

    /// Label and value of everything that is known.
    pub fn lines(&self) -> Vec<(&'static str, String)> {
        let mut model = self.model.clone();
        if !model.to_lowercase().starts_with(&self.maker.to_lowercase()) {
            model = format!("{} {model}", self.maker);
        }
        let mut processor = self.processor.clone();
        if self.threads > 0 && !processor.is_empty() {
            processor += &format!("（{} 執行緒）", self.threads);
        }
        let memory = (self.memory > 0).then(|| gigabytes(self.memory));
        let disk = |disk: &Disk| {
            let (size, free) = (gigabytes(disk.size), gigabytes(disk.free));
            format!("{} {size}，剩餘 {free}", disk.name)
        };
        [
            ("電腦型號", model.trim().to_owned()),
            ("處理器", processor),
            ("記憶體", memory.unwrap_or_default()),
            ("顯示卡", self.graphics.join("\n")),
            (
                "硬碟",
                self.disks.iter().map(disk).collect::<Vec<_>>().join("\n"),
            ),
            ("作業系統", self.system.clone()),
            ("螢幕", self.screens.join("\n")),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .collect()
    }
}

/// Counted like Windows does.
fn gigabytes(bytes: u64) -> String {
    let size = bytes as f64 / 1024f64.powi(3);
    if size >= 1000.0 {
        format!("{:.2} TB", size / 1024.0)
    } else if size >= 10.0 {
        format!("{size:.0} GB")
    } else {
        format!("{size:.1} GB")
    }
}

#[cfg(windows)]
mod system {
    use windows::{
        Win32::{
            Graphics::{
                Dxgi::{
                    CreateDXGIFactory1, DXGI_ADAPTER_FLAG, DXGI_ADAPTER_FLAG_SOFTWARE,
                    IDXGIFactory1,
                },
                Gdi::{
                    DEVMODEW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW,
                    ENUM_CURRENT_SETTINGS, EnumDisplayDevicesW, EnumDisplaySettingsW,
                },
            },
            Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
            System::{
                Registry::{
                    HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
                },
                SystemInformation::{
                    GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
                },
            },
        },
        core::{HSTRING, PCWSTR, w},
    };

    use super::{Disk, Specs};

    const PROCESSOR: PCWSTR = w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0");
    const BOARD: PCWSTR = w!("HARDWARE\\DESCRIPTION\\System\\BIOS");
    const WINDOWS: PCWSTR = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    const DRIVE_FIXED: u32 = 3;

    fn registry(key: PCWSTR, name: PCWSTR) -> String {
        let mut text = [0u16; 256];
        let mut size = size_of_val(&text) as u32;
        let _ = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key,
                name,
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        until_zero(&text)
    }

    fn until_zero(text: &[u16]) -> String {
        let length = text.iter().position(|unit| *unit == 0);
        String::from_utf16_lossy(&text[..length.unwrap_or(text.len())])
    }

    pub fn specs() -> Specs {
        Specs {
            maker: registry(BOARD, w!("SystemManufacturer")),
            model: registry(BOARD, w!("SystemProductName")),
            processor: registry(PROCESSOR, w!("ProcessorNameString")),
            threads: 0,
            memory: memory(),
            graphics: graphics().unwrap_or_default(),
            disks: disks(),
            system: version(),
            screens: screens(),
        }
    }

    fn memory() -> u64 {
        let mut kilobytes = 0;
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetPhysicallyInstalledSystemMemory(&mut kilobytes).is_ok() {
                kilobytes * 1024
            } else if GlobalMemoryStatusEx(&mut status).is_ok() {
                // Virtual machines only know this one.
                status.ullTotalPhys
            } else {
                0
            }
        }
    }

    fn graphics() -> windows::core::Result<Vec<String>> {
        let mut names = Vec::new();
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut index = 0;
            while let Ok(adapter) = factory.EnumAdapters1(index) {
                index += 1;
                let about = adapter.GetDesc1()?;
                let flags = DXGI_ADAPTER_FLAG(about.Flags as i32);
                let name = until_zero(&about.Description);
                if !flags.contains(DXGI_ADAPTER_FLAG_SOFTWARE) && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        Ok(names)
    }

    fn disks() -> Vec<Disk> {
        let present = unsafe { GetLogicalDrives() };
        ('A'..='Z')
            .enumerate()
            .filter(|(bit, _)| present & 1 << bit != 0)
            .filter_map(|(_, letter)| {
                let root = HSTRING::from(format!("{letter}:\\"));
                let (mut size, mut free) = (0, 0);
                unsafe {
                    if GetDriveTypeW(&root) != DRIVE_FIXED {
                        return None;
                    }
                    GetDiskFreeSpaceExW(&root, None, Some(&mut size), Some(&mut free)).ok()?;
                }
                let name = format!("{letter}:");
                Some(Disk { name, size, free })
            })
            .collect()
    }

    fn version() -> String {
        let build = registry(WINDOWS, w!("CurrentBuildNumber"));
        let mut name = registry(WINDOWS, w!("ProductName"));
        // Windows 11 still calls itself 10 there.
        if build.parse::<u32>().is_ok_and(|build| build >= 22000) {
            name = name.replace("Windows 10", "Windows 11");
        }
        let release = registry(WINDOWS, w!("DisplayVersion"));
        format!("{name} {release}（組建 {build}）")
    }

    fn screens() -> Vec<String> {
        let mut screens = Vec::new();
        for index in 0.. {
            let mut device = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            let mut mode = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            unsafe {
                if !EnumDisplayDevicesW(None, index, &mut device, 0).as_bool() {
                    break;
                }
                let name = PCWSTR(device.DeviceName.as_ptr());
                if device
                    .StateFlags
                    .contains(DISPLAY_DEVICE_ATTACHED_TO_DESKTOP)
                    && EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut mode).as_bool()
                {
                    let (width, height) = (mode.dmPelsWidth, mode.dmPelsHeight);
                    screens.push(format!(
                        "{width} × {height}，{} Hz",
                        mode.dmDisplayFrequency
                    ));
                }
            }
        }
        screens
    }
}

#[cfg(not(windows))]
mod system {
    use super::Specs;

    fn file(path: &str) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn output(program: &str, arguments: &[&str]) -> String {
        let output = std::process::Command::new(program).args(arguments).output();
        let output = output.map(|output| output.stdout).unwrap_or_default();
        String::from_utf8_lossy(&output).trim().to_owned()
    }

    /// The value behind `name` in a file of lines.
    fn value(text: &str, name: &str) -> String {
        let line = text.lines().find_map(|line| line.strip_prefix(name));
        let value = line
            .unwrap_or_default()
            .trim_start_matches([' ', '\t', ':', '=']);
        value.trim_matches('"').to_owned()
    }

    pub fn specs() -> Specs {
        if cfg!(target_os = "macos") {
            return Specs {
                maker: "Apple".to_owned(),
                model: output("/usr/sbin/sysctl", &["-n", "hw.model"]),
                processor: output("/usr/sbin/sysctl", &["-n", "machdep.cpu.brand_string"]),
                memory: output("/usr/sbin/sysctl", &["-n", "hw.memsize"])
                    .parse()
                    .unwrap_or(0),
                system: format!("macOS {}", output("/usr/bin/sw_vers", &["-productVersion"])),
                ..Default::default()
            };
        }
        let memory = value(&file("/proc/meminfo"), "MemTotal");
        let kilobytes = memory.split(' ').next().and_then(|n| n.parse::<u64>().ok());
        Specs {
            maker: file("/sys/class/dmi/id/sys_vendor"),
            model: file("/sys/class/dmi/id/product_name"),
            processor: value(&file("/proc/cpuinfo"), "model name"),
            memory: kilobytes.unwrap_or(0) * 1024,
            system: value(&file("/etc/os-release"), "PRETTY_NAME"),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_is_described() {
        let specs = Specs::of_this_computer();
        for (label, value) in specs.lines() {
            println!("{label}: {value}");
        }
        assert!(!specs.processor.is_empty() && !specs.system.is_empty());
        assert!(specs.memory > 1 << 30);
        let json = serde_json::to_string(&specs).unwrap();
        assert_eq!(serde_json::from_str::<Specs>(&json).unwrap(), specs);
    }

    #[test]
    fn what_others_send_is_safe_to_show() {
        let specs = Specs {
            processor: format!("A\n\n B\u{7}{}", "x".repeat(500)),
            graphics: vec!["GPU".to_owned(); 500],
            disks: vec![Disk {
                name: "C:".to_owned(),
                size: 1 << 30,
                free: u64::MAX,
            }],
            ..Default::default()
        }
        .tidied();
        assert!(specs.processor.starts_with("A B x"));
        assert_eq!(specs.processor.chars().count(), 120);
        assert_eq!(specs.graphics.len(), MAX_ITEMS);
        assert_eq!(specs.disks[0].free, 1 << 30);
        assert_eq!(specs.lines().len(), 3);
        // Fields of other versions are no reason to show nothing.
        assert!(serde_json::from_str::<Specs>(r#"{"new":1}"#).is_ok());
    }
}
