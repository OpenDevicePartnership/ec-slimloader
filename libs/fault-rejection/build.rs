fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(fault_rejection_thumbv8m_main_eabihf)");

    // Stable Rust does not expose ARM target_feature cfgs. Match only the
    // target whose 16-register VFP file we know; leave other ARM targets alone.
    if std::env::var("TARGET").as_deref() == Ok("thumbv8m.main-none-eabihf") {
        println!("cargo::rustc-cfg=fault_rejection_thumbv8m_main_eabihf");
    }
}
