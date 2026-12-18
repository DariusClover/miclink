#[cfg(target_os = "android")]
mod capture;
#[cfg(target_os = "android")]
mod session;

#[cfg(any(target_os = "android", test))]
mod outbound;

uniffi::setup_scaffolding!();
