//! Read-only vendor metadata transport. Never retry a rejected proxy directly.
use crate::config::Network;
use serde_json::Value;

#[derive(PartialEq, Eq)]
enum Route<'a> {
    System,
    Direct,
    HttpProxy(&'a str),
}

fn route(network: &Network) -> Result<Route<'_>, String> {
    network.validate()?;
    match (network.mode.as_str(), network.url.as_deref()) {
        ("system", None) => Ok(Route::System),
        ("direct", None) => Ok(Route::Direct),
        ("proxy", Some(url)) => {
            let (scheme, host) = url.split_once("://").ok_or("Invalid proxy")?;
            // Named WinHTTP proxies use HTTP CONNECT for an HTTPS destination.
            // Stripping an https:// proxy scheme would change the proxy transport.
            if !scheme.eq_ignore_ascii_case("http") {
                return Err(
                    "Vendor queries require an HTTP proxy. HTTPS proxy transport is unsupported."
                        .into(),
                );
            }
            Ok(Route::HttpProxy(host.trim_end_matches('/')))
        }
        _ => Err("Invalid proxy configuration".into()),
    }
}

// Callers build fixed API paths from constants and numeric major versions.
// No URL supplied by a server or a profile can choose another destination.
fn endpoint(url: &str) -> Result<(&str, &str), String> {
    let (host, path) = url
        .strip_prefix("https://")
        .and_then(|suffix| suffix.split_once('/'))
        .ok_or("Expected a vendor HTTPS API endpoint")?;
    if !matches!(host, "java.oraclecloud.com" | "api.adoptium.net")
        || path.is_empty()
        || path.starts_with('/')
        || path.len() > 2048
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_?=&-".contains(&b))
    {
        return Err("Unrecognized vendor API endpoint".into());
    }
    Ok((host, path))
}

pub fn get_json(url: &str, network: &Network) -> Result<Value, String> {
    let (host, path) = endpoint(url)?;
    let bytes = fetch(host, path, network, "application/json")?;
    serde_json::from_slice(&bytes).map_err(|_| "Invalid vendor JSON response".into())
}

// This is the source of the table on adoptium.net/support. Do not allow
// arbitrary GitHub content or follow redirects from the fixed destination.
pub(crate) fn temurin_roadmap(network: &Network) -> Result<String, String> {
    let bytes = fetch(
        "raw.githubusercontent.com",
        "adoptium/adoptium.net/main/content/asciidoc-pages/support/_partials/support-table.adoc",
        network,
        "text/plain",
    )
    .map_err(|e| format!("Cannot read the Adoptium support roadmap. {e}"))?;
    String::from_utf8(bytes).map_err(|_| "Invalid Adoptium support roadmap encoding".into())
}

fn fetch(host: &str, path: &str, network: &Network, accept: &str) -> Result<Vec<u8>, String> {
    let route = route(network)?;
    #[cfg(windows)]
    {
        windows::get(host, path, route, accept)
    }
    #[cfg(not(windows))]
    {
        let _ = (host, path, route, accept);
        Err("Live vendor queries require Windows".into())
    }
}

#[cfg(windows)]
mod windows {
    use super::Route;
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Networking::WinHttp::*;

    const MAX_BODY: usize = 4 * 1024 * 1024;
    const TIME_LIMIT: Duration = Duration::from_secs(25);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn check(success: i32) -> Result<(), String> {
        if success == 0 {
            let code = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or_default();
            return Err(format!("Vendor query failed (WinHTTP {code})"));
        }
        Ok(())
    }

    struct Handle(*mut c_void);

    impl Handle {
        fn new(handle: *mut c_void) -> Result<Self, String> {
            check(i32::from(!handle.is_null()))?;
            Ok(Self(handle))
        }

        fn set(&self, option: u32, value: u32) -> Result<(), String> {
            // SAFETY: All options used here take one DWORD by value through
            // a pointer for the duration of this synchronous call.
            check(unsafe {
                WinHttpSetOption(
                    self.0,
                    option,
                    (&raw const value).cast(),
                    size_of::<u32>() as u32,
                )
            })
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: Handles are non-null, uniquely owned and never cloned.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }

    pub(super) fn get(
        host: &str,
        path: &str,
        route: Route<'_>,
        accept: &str,
    ) -> Result<Vec<u8>, String> {
        let started = Instant::now();
        let (access, proxy) = match route {
            Route::System => (WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None),
            Route::Direct => (WINHTTP_ACCESS_TYPE_NO_PROXY, None),
            Route::HttpProxy(authority) => (WINHTTP_ACCESS_TYPE_NAMED_PROXY, Some(wide(authority))),
        };
        let agent = wide(concat!("zhdpt-jdkm/", env!("CARGO_PKG_VERSION")));
        let server = wide(host);
        let object = wide(&format!("/{path}"));
        let headers = wide(&format!("Accept: {accept}\r\nCache-Control: no-cache\r\n"));
        // SAFETY: All string arguments are NUL-terminated and live through
        // the synchronous request. A null bypass list forces the named proxy.
        // Child handles are closed before their parents in reverse drop order.
        let session = Handle::new(unsafe {
            WinHttpOpen(
                agent.as_ptr(),
                access,
                proxy.as_ref().map_or(null(), |p| p.as_ptr()),
                null(),
                0,
            )
        })?;
        // SAFETY: The non-null session remains live until the request is done.
        check(unsafe { WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 10000) })?;
        session.set(WINHTTP_OPTION_CONNECT_RETRIES, 1)?;
        // SAFETY: Fixed HTTPS port and a validated server name.
        let connection =
            Handle::new(unsafe { WinHttpConnect(session.0, server.as_ptr(), 443, 0) })?;
        // SAFETY: Null verb defaults to GET. Use the Windows certificate policy.
        let request = Handle::new(unsafe {
            WinHttpOpenRequest(
                connection.0,
                null(),
                object.as_ptr(),
                null(),
                null(),
                null(),
                WINHTTP_FLAG_SECURE,
            )
        })?;
        request.set(
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        )?;
        request.set(
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS,
        )?;
        // SAFETY: Headers exclude the terminating NUL. There is no body and
        // the optional context and response parameter are unused.
        unsafe {
            check(WinHttpSendRequest(
                request.0,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                null(),
                0,
                0,
                0,
            ))?;
            check(WinHttpReceiveResponse(request.0, null_mut()))?;
        }
        let mut status = 0_u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: The numeric status query writes a DWORD into status.
        check(unsafe {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&raw mut status).cast(),
                &mut size,
                null_mut(),
            )
        })?;
        if status != 200 {
            return Err(format!("Vendor query returned HTTP {status}"));
        }
        let mut body = Vec::new();
        let mut chunk = [0_u8; 16384];
        while started.elapsed() < TIME_LIMIT {
            let mut read = 0;
            // SAFETY: WinHTTP receives the exact writable buffer capacity.
            check(unsafe {
                WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                )
            })?;
            if read == 0 && started.elapsed() < TIME_LIMIT {
                return Ok(body);
            }
            if body.len() + read as usize > MAX_BODY {
                return Err("Vendor response exceeds 4 MiB".into());
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        Err("Vendor query timed out".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_approved_https_api_hosts_and_paths_are_accepted() {
        for good in [
            "https://api.adoptium.net/v3/info/available_releases",
            "https://api.adoptium.net/v3/assets/latest/21/hotspot?os=windows&image_type=jdk",
            "https://java.oraclecloud.com/javaVersions?isSupportedVersion=true",
            "https://java.oraclecloud.com/currentJavaReleases/21?osFamily=windows&architecture=x64&artifactType=JDK",
        ] {
            assert!(endpoint(good).is_ok());
        }
        for bad in [
            "http://api.adoptium.net/v3",
            "https://api.adoptium.net.example.org/v3",
            "https://api.adoptium.net@other.example/v3",
            "https://api.adoptium.net:8080/v3",
            "https://api.adoptium.net//other.example",
            "https://api.adoptium.net/v3\r\nHeader:value",
            "https://java.oraclecloud.com/v1/../v2",
        ] {
            assert!(endpoint(bad).is_err());
        }
    }

    #[test]
    fn route_is_explicit_and_never_downgrades_or_exposes_a_proxy() {
        let mut network = Network::default();
        assert!(route(&network).unwrap() == Route::System);
        network.mode = "direct".into();
        assert!(route(&network).unwrap() == Route::Direct);
        network.mode = "proxy".into();
        assert!(route(&network).is_err());
        network.url = Some("HTTP://proxy.invalid:8080/".into());
        assert!(route(&network).unwrap() == Route::HttpProxy("proxy.invalid:8080"));
        for rejected in [
            "http://user:secret@proxy.invalid",
            "https://proxy.invalid:443",
        ] {
            network.url = Some(rejected.into());
            let error = route(&network).err().unwrap();
            assert!(!error.contains("proxy.invalid") && !error.contains("secret"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn explicit_proxy_receives_connect_and_denial_stops_the_query() {
        use std::io::{BufRead, BufReader, ErrorKind, Write};
        use std::net::TcpListener;
        use std::thread;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let network = Network {
            mode: "proxy".into(),
            url: Some(format!("http://{}", listener.local_addr().unwrap())),
        };
        let proxy = thread::spawn(move || {
            let start = Instant::now();
            let mut socket = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(e)
                        if e.kind() == ErrorKind::WouldBlock && start.elapsed().as_secs() < 5 =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => panic!("Expected a local proxy connection: {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut lines = BufReader::new(&socket).lines().map(Result::unwrap);
            let first = lines.next().unwrap();
            for line in lines {
                if line.is_empty() {
                    break;
                }
                assert!(
                    !line
                        .to_ascii_lowercase()
                        .starts_with("proxy-authorization:")
                );
            }
            socket
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            first
        });
        let result = get_json(
            "https://api.adoptium.net/v3/info/available_releases",
            &network,
        );
        assert!(
            proxy
                .join()
                .unwrap()
                .starts_with("CONNECT api.adoptium.net:443 ")
        );
        let error = result.unwrap_err();
        assert!(!error.contains("127.0.0.1"));
    }
}
