//! Container-runtime connection discovery for the local engine.
//!
//! Banner's local engine speaks the Docker Engine API via `bollard`, which
//! podman implements compatibly through its Docker-compatible socket. This
//! module resolves which socket to use, in order:
//!
//! 1. `BANNER_SOCKET` - an explicit socket path or `unix://`/`tcp://` URI.
//! 2. `DOCKER_HOST` - the standard Docker/podman environment variable.
//! 3. The podman user socket (`$XDG_RUNTIME_DIR/podman/podman.sock`).
//! 4. Bollard's local defaults (`/var/run/docker.sock`, etc.).
//!
//! This makes the engine work against both docker and podman without code
//! changes - just point `BANNER_SOCKET` (or `DOCKER_HOST`) at whichever
//! runtime you use.

use std::error::Error;

use bollard::Docker;

/// Resolve and connect to the container runtime.
///
/// # Errors
///
/// Returns an error if no socket can be resolved or the connection fails.
pub fn connect_docker() -> Result<Docker, Box<dyn Error + Send + Sync>> {
    // 1. explicit override
    if let Some(socket) = std::env::var("BANNER_SOCKET").ok().filter(|s| !s.trim().is_empty()) {
        if let Some(docker) = try_connect_uri(&socket) {
            log::info!(target: "task_log", "connecting to container runtime via BANNER_SOCKET: {socket}");
            return Ok(docker);
        }
        log::warn!(target: "task_log", "BANNER_SOCKET={socket} could not be used; falling back");
    }

    // 2. DOCKER_HOST
    if let Some(host) = std::env::var("DOCKER_HOST").ok().filter(|s| !s.trim().is_empty()) {
        if let Some(docker) = try_connect_uri(&host) {
            log::info!(target: "task_log", "connecting to container runtime via DOCKER_HOST: {host}");
            return Ok(docker);
        }
        log::info!(target: "task_log", "DOCKER_HOST={host} could not be used; falling back");
    }

    // 3. podman user socket
    if let Some(path) = podman_user_socket() {
        if path.exists() {
            if let Some(docker) = try_connect_path(&path) {
                log::info!(target: "task_log", "connecting to podman socket: {}", path.display());
                return Ok(docker);
            }
        }
    }

    // 4. bollard defaults
    log::info!(target: "task_log", "connecting to container runtime via local defaults");
    Ok(Docker::connect_with_local_defaults()?)
}

/// Try to connect from a `unix://` or `tcp://` URI, or a bare path.
fn try_connect_uri(uri: &str) -> Option<Docker> {
    if let Some(path) = uri.strip_prefix("unix://") {
        return try_connect_path(std::path::Path::new(path));
    }
    if let Some(addr) = uri.strip_prefix("tcp://") {
        return match Docker::connect_with_http(addr, 10, bollard::API_DEFAULT_VERSION) {
            Ok(docker) => Some(docker),
            Err(e) => {
                log::warn!(target: "task_log", "tcp connect to {addr} failed: {e:?}");
                None
            }
        };
    }
    // bare path
    try_connect_path(std::path::Path::new(uri))
}

/// Try to connect to a unix socket at `path`.
fn try_connect_path(path: &std::path::Path) -> Option<Docker> {
    match Docker::connect_with_socket(&path.to_string_lossy(), 10, bollard::API_DEFAULT_VERSION) {
        Ok(docker) => Some(docker),
        Err(e) => {
            log::info!(target: "task_log", "socket connect to {} failed: {e:?}", path.display());
            None
        }
    }
}

/// The standard podman user socket location, if discoverable.
fn podman_user_socket() -> Option<std::path::PathBuf> {
    // XDG_RUNTIME_DIR is the canonical location for the rootless podman socket.
    if let Some(runtime_dir) = std::env::var("XDG_RUNTIME_DIR").ok().filter(|s| !s.trim().is_empty()) {
        let path = std::path::Path::new(&runtime_dir).join("podman").join("podman.sock");
        return Some(path);
    }
    // fall back to a numeric uid guess under /run/user
    if let Ok(uid) = std::env::var("UID") {
        let path = std::path::Path::new("/run/user")
            .join(uid)
            .join("podman")
            .join("podman.sock");
        return Some(path);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn podman_socket_uses_xdg_runtime_dir() {
        // SAFETY-free: this test sets env vars in a single-threaded test.
        std::env::set_var("XDG_RUNTIME_DIR", "/run/user/1000");
        let path = podman_user_socket().unwrap();
        assert_eq!(path, std::path::Path::new("/run/user/1000/podman/podman.sock"));
        std::env::remove_var("XDG_RUNTIME_DIR");
    }

    #[test]
    fn try_connect_uri_handles_unix_prefix() {
        // a nonexistent path should not panic, just return None
        assert!(try_connect_uri("unix:///nonexistent/socket.sock").is_none());
    }

    #[test]
    fn try_connect_uri_handles_bare_path() {
        assert!(try_connect_uri("/nonexistent/socket.sock").is_none());
    }
}