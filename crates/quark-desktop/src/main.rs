fn main() {
    if let Err(error) =
        quark_ui::desktop::run(std::sync::Arc::new(quark_desktop::DesktopBackend::default()))
    {
        eprintln!("Quark: {error}");
        std::process::exit(1);
    }
}
