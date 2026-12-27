fn main() {
    #[cfg(all(target_os = "windows", feature = "desktop"))]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let ico = std::path::Path::new("windows/app.ico");
            if ico.exists() {
                println!("cargo:rerun-if-changed=windows/app.ico");
                println!("cargo:rerun-if-env-changed=APP_VERSION");

                let raw_ver = std::env::var("APP_VERSION")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                let clean_ver = raw_ver.trim().trim_start_matches('v').to_string();

                let mut res = winresource::WindowsResource::new();
                res.set_icon("windows/app.ico");
                res.set("ProductName", "Agent Token Monitor");
                res.set("FileDescription", "Agent Token & API Value Telemetry Monitor");
                res.set("ProductVersion", &clean_ver);
                res.set("FileVersion", &clean_ver);

                let numeric = clean_ver.split('-').next().unwrap_or(&clean_ver);
                let mut parts = numeric.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
                let major = parts.next().unwrap_or(0) & 0xFFFF;
                let minor = parts.next().unwrap_or(0) & 0xFFFF;
                let patch = parts.next().unwrap_or(0) & 0xFFFF;
                let packed = (major << 48) | (minor << 32) | (patch << 16);
                res.set_version_info(winresource::VersionInfo::FILEVERSION, packed);
                res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);

                if let Err(e) = res.compile() {
                    println!("cargo:warning=winresource failed: {e}");
                }
            }
        }
    }
}
