#[cfg(target_os = "android")]
mod capture;
#[cfg(target_os = "android")]
mod session;

uniffi::setup_scaffolding!();
