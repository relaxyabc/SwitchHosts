fn main() {
    slint_build::compile("ui/app.slint").expect("failed to compile Slint UI");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let result = winresource::WindowsResource::new()
            .set("FileDescription", "SwitchHosts Native")
            .set("ProductName", "SwitchHosts Native")
            .set_icon("assets/app-icon.ico")
            .compile();
        if let Err(e) = result {
            eprintln!("嵌入应用图标资源失败：{e}");
        }
    }
}
