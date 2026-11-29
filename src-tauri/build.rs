fn main() {
    // MinGW: a C++ futtatókönyvtár (OpenH264) statikusan, hogy egyetlen .exe elég legyen.
    // Az OpenH264 dinamikusan kéri a libstdc++-t, ezért a statikus archívumot ".dll.a" néven tesszük előre a keresési útvonalon.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("static-cxx");
        let _ = std::fs::create_dir_all(&out);
        for (lib, file) in [("stdc++", "libstdc++.a"), ("gcc_s", "libgcc_eh.a")] {
            let gcc = if cfg!(windows) { "g++".to_string() } else { "x86_64-w64-mingw32-g++".to_string() };
            if let Ok(o) = std::process::Command::new(&gcc).arg(format!("-print-file-name={file}")).output() {
                let p = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if std::path::Path::new(&p).is_absolute() && std::path::Path::new(&p).exists() {
                    let _ = std::fs::copy(&p, out.join(format!("lib{lib}.dll.a")));
                }
            }
        }
        println!("cargo:rustc-link-search=native={}", out.display());
        println!("cargo:rustc-link-arg-bins=-static-libgcc");
        println!("cargo:rustc-link-arg-bins=-static-libstdc++");
    }
    tauri_build::build()
}
