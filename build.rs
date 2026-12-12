fn main() {
    println!("cargo:rerun-if-changed=assets/open-mydesk.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/open-mydesk.ico")
        .compile()
        .expect("embed Windows application icon");
}
