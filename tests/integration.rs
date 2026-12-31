#[cfg(unix)]
pub mod support;

#[cfg(unix)]
#[path = "integration/api_ping.rs"]
mod api_ping;

#[cfg(all(unix, not(target_os = "macos")))]
#[path = "integration/auto_detect.rs"]
mod auto_detect;

#[cfg(unix)]
#[path = "integration/broken_pipe.rs"]
mod broken_pipe;

#[cfg(all(unix, not(target_os = "macos")))]
mod cli;

#[cfg(unix)]
#[path = "integration/client_mode.rs"]
mod client_mode;

#[cfg(unix)]
#[path = "integration/cross_area.rs"]
mod cross_area;

#[cfg(unix)]
#[path = "integration/detach_reattach.rs"]
mod detach_reattach;

#[cfg(target_os = "linux")]
#[path = "integration/host_shutdown.rs"]
mod host_shutdown;

#[cfg(unix)]
#[path = "integration/live_handoff.rs"]
mod live_handoff;

#[cfg(all(unix, not(target_os = "macos")))]
#[path = "integration/machine_api.rs"]
mod machine_api;

#[cfg(unix)]
#[path = "integration/machine_setup.rs"]
mod machine_setup;

#[cfg(unix)]
#[path = "integration/multi_client.rs"]
mod multi_client;

#[cfg(unix)]
#[path = "integration/remote_attach.rs"]
mod remote_attach;

#[cfg(unix)]
#[path = "integration/server_headless.rs"]
mod server_headless;

#[path = "integration/session_delete.rs"]
mod session_delete;

#[cfg(unix)]
#[path = "integration/session_restore.rs"]
mod session_restore;

#[cfg(windows)]
#[path = "integration/windows_server_security.rs"]
mod windows_server_security;
