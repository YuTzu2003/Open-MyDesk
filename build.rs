fn main() {
    println!("cargo:rerun-if-changed=assets/open-mydesk.ico");
    #[cfg(windows)]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("assets/open-mydesk.ico")
            .compile()
            .expect("embed Windows application icon");
    }
}
