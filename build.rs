fn main() {
    println!("cargo:rerun-if-changed=assets/open-mydesk.ico");
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("assets/open-mydesk.ico")
            .set("FileDescription", "Open-MyDesk")
            .set("ProductName", "Open-MyDesk")
            .compile()
            .expect("embed Windows application icon");
    }
}
