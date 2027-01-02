//! Minimal cross-platform HTTP client facade.
//! - Windows: native `winhttp.dll` (zero external crates, system proxy, SChannel TLS 1.3, OS gzip!).
//! - Linux / non-Windows: `ureq` with `rustls` (`ring`), zero OpenSSL dependency.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::io;
    use std::ptr;
    use std::sync::Arc;

    type HInternet = *mut c_void;

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_OPTION_DISABLE_FEATURE: u32 = 63;
    const WINHTTP_DISABLE_COOKIES: u32 = 0x0000_0001;
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
    const WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP: u32 = 1;
    const WINHTTP_OPTION_DECOMPRESSION: u32 = 118;
    const WINHTTP_DECOMPRESSION_FLAG_ALL: u32 = 0x0000_0003;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_RAW_HEADERS_CRLF: u32 = 22;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            psz_agent_w: *const u16,
            dw_access_type: u32,
            psz_proxy_w: *const u16,
            psz_proxy_bypass_w: *const u16,
            dw_flags: u32,
        ) -> HInternet;
        fn WinHttpConnect(
            h_session: HInternet,
            pswz_server_name: *const u16,
            n_server_port: u16,
            dw_reserved: u32,
        ) -> HInternet;
        fn WinHttpOpenRequest(
            h_connect: HInternet,
            pwsz_verb: *const u16,
            pwsz_object_name: *const u16,
            pwsz_version: *const u16,
            pwsz_referrer: *const u16,
            ppwsz_accept_types: *const *const u16,
            dw_flags: u32,
        ) -> HInternet;
        fn WinHttpAddRequestHeaders(
            h_request: HInternet,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            dw_modifiers: u32,
        ) -> i32;
        fn WinHttpSetOption(
            h_internet: HInternet,
            dw_option: u32,
            lp_buffer: *const c_void,
            dw_buffer_length: u32,
        ) -> i32;
        fn WinHttpSetTimeouts(
            h_internet: HInternet,
            n_resolve_timeout: i32,
            n_connect_timeout: i32,
            n_send_timeout: i32,
            n_receive_timeout: i32,
        ) -> i32;
        fn WinHttpSendRequest(
            h_request: HInternet,
            lpsz_headers: *const u16,
            dw_headers_length: u32,
            lp_optional: *const c_void,
            dw_optional_length: u32,
            dw_total_length: u32,
            dw_context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(h_request: HInternet, lp_reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            h_request: HInternet,
            dw_info_level: u32,
            pwsz_name: *const u16,
            lp_buffer: *mut c_void,
            lpdw_buffer_length: *mut u32,
            lpdw_index: *mut u32,
        ) -> i32;
        fn WinHttpReadData(
            h_file: HInternet,
            lp_buffer: *mut c_void,
            dw_number_of_bytes_to_read: u32,
            lpdw_number_of_bytes_read: *mut u32,
        ) -> i32;
        fn WinHttpCloseHandle(h_internet: HInternet) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct HandleGuard(HInternet);
    unsafe impl Send for HandleGuard {}
    unsafe impl Sync for HandleGuard {}
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    #[derive(Clone)]
    pub struct Agent {
        session: Option<Arc<HandleGuard>>,
        follow_redirects: bool,
        auto_decompress: bool,
        timeouts_ms: (i32, i32, i32, i32), // resolve, connect, send, receive
    }

    fn shared_session() -> Option<Arc<HandleGuard>> {
        static SESSION: std::sync::OnceLock<Option<Arc<HandleGuard>>> = std::sync::OnceLock::new();
        SESSION
            .get_or_init(|| {
                let ua = to_wide("VKTiny");
                let mut h = unsafe {
                    WinHttpOpen(
                        ua.as_ptr(),
                        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                        ptr::null(),
                        ptr::null(),
                        0,
                    )
                };
                if h.is_null() {
                    h = unsafe {
                        WinHttpOpen(
                            ua.as_ptr(),
                            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                            ptr::null(),
                            ptr::null(),
                            0,
                        )
                    };
                }
                if h.is_null() {
                    None
                } else {
                    Some(Arc::new(HandleGuard(h)))
                }
            })
            .clone()
    }

    impl Agent {
        fn create(
            follow_redirects: bool,
            auto_decompress: bool,
            timeouts_ms: (i32, i32, i32, i32),
        ) -> Self {
            // Share one WinHTTP session across the whole process so proxy detection runs once
            // and TLS/TCP connection pools are reused across VK API, streams, segments, and covers.
            Self {
                session: shared_session(),
                follow_redirects,
                auto_decompress,
                timeouts_ms,
            }
        }

        pub fn new(timeout_secs: u64, follow_redirects: bool) -> Self {
            let ms = (timeout_secs.saturating_mul(1000)).min(i32::MAX as u64) as i32;
            Self::create(follow_redirects, true, (ms, ms, ms, ms))
        }

        pub fn new_streaming() -> Self {
            // No gzip auto-decompress so Content-Length & Range byte offsets stay exact.
            Self::create(true, false, (10_000, 10_000, 10_000, 15_000))
        }

        pub fn new_segment() -> Self {
            Self::create(true, false, (8_000, 8_000, 15_000, 15_000))
        }

        pub fn get(&self, url: &str) -> Request {
            Request {
                agent: self.clone(),
                method: "GET",
                url: url.to_string(),
                headers: Vec::new(),
                follow_redirects: self.follow_redirects,
            }
        }

        pub fn post(&self, url: &str) -> Request {
            Request {
                agent: self.clone(),
                method: "POST",
                url: url.to_string(),
                headers: Vec::new(),
                follow_redirects: self.follow_redirects,
            }
        }
    }

    pub struct Request {
        agent: Agent,
        method: &'static str,
        url: String,
        headers: Vec<(String, String)>,
        follow_redirects: bool,
    }

    impl Request {
        pub fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        pub fn no_redirects(mut self) -> Self {
            self.follow_redirects = false;
            self
        }

        pub fn call(self) -> Result<Response, String> {
            self.execute(None)
        }

        pub fn send_form<'a>(
            mut self,
            form: impl IntoIterator<Item = (&'a str, &'a str)>,
        ) -> Result<Response, String> {
            let mut body = String::new();
            for (k, v) in form {
                if !body.is_empty() {
                    body.push('&');
                }
                percent_encode_form(&mut body, k);
                body.push('=');
                percent_encode_form(&mut body, v);
            }
            if !self
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                self.headers.push((
                    "Content-Type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                ));
            }
            self.execute(Some(body.as_bytes()))
        }

        pub fn send_str(self, body: &str) -> Result<Response, String> {
            self.execute(Some(body.as_bytes()))
        }

        fn execute(self, body: Option<&[u8]>) -> Result<Response, String> {
            let Some(session) = self.agent.session else {
                return Err("WinHttpOpen failed".to_string());
            };
            let has_sensitive_hdr = self.headers.iter().any(|(k, _)| {
                k.eq_ignore_ascii_case("cookie") || k.eq_ignore_ascii_case("authorization")
            });
            let manual_redirects = self.follow_redirects && has_sensitive_hdr;
            let mut cur_url = self.url;
            let mut cur_method = self.method;
            let mut cur_headers = self.headers;
            let mut cur_body: Option<&[u8]> = body;

            for hop in 0..=10u8 {
                let parsed = parse_url(&cur_url)?;
                let host_w = to_wide(&parsed.host);
                let verb_w = to_wide(cur_method);
                let path_w = to_wide(&parsed.path_and_query);

                let h_conn =
                    unsafe { WinHttpConnect(session.0, host_w.as_ptr(), parsed.port, 0) };
                if h_conn.is_null() {
                    return Err(format!("WinHttpConnect error {}", unsafe { GetLastError() }));
                }
                let conn = HandleGuard(h_conn);

                let req_flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
                let h_req = unsafe {
                    WinHttpOpenRequest(
                        conn.0,
                        verb_w.as_ptr(),
                        path_w.as_ptr(),
                        ptr::null(),
                        ptr::null(),
                        ptr::null(),
                        req_flags,
                    )
                };
                if h_req.is_null() {
                    return Err(format!("WinHttpOpenRequest error {}", unsafe {
                        GetLastError()
                    }));
                }
                let req = HandleGuard(h_req);

                unsafe {
                    let (rt, ct, st, rvt) = self.agent.timeouts_ms;
                    let _ = WinHttpSetTimeouts(req.0, rt, ct, st, rvt);
                    // Always manage Cookie explicitly per host in Rust; never let WinHTTP attach stale cookies!
                    let disable_cookies: u32 = WINHTTP_DISABLE_COOKIES;
                    let _ = WinHttpSetOption(
                        req.0,
                        WINHTTP_OPTION_DISABLE_FEATURE,
                        &disable_cookies as *const u32 as *const c_void,
                        4,
                    );
                    let redir_policy: u32 = if self.follow_redirects && !manual_redirects {
                        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
                    } else {
                        WINHTTP_OPTION_REDIRECT_POLICY_NEVER
                    };
                    let _ = WinHttpSetOption(
                        req.0,
                        WINHTTP_OPTION_REDIRECT_POLICY,
                        &redir_policy as *const u32 as *const c_void,
                        4,
                    );
                    if self.agent.auto_decompress {
                        let decomp: u32 = WINHTTP_DECOMPRESSION_FLAG_ALL;
                        let _ = WinHttpSetOption(
                            req.0,
                            WINHTTP_OPTION_DECOMPRESSION,
                            &decomp as *const u32 as *const c_void,
                            4,
                        );
                    }
                }

                for (name, value) in &cur_headers {
                    // Reject CRLF header injection
                    if name.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
                        return Err("Invalid HTTP header".to_string());
                    }
                    let line = format!("{name}: {value}\r\n");
                    let line_w = to_wide(&line);
                    let mods = WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE;
                    let ok = unsafe {
                        WinHttpAddRequestHeaders(
                            req.0,
                            line_w.as_ptr(),
                            line_w.len().saturating_sub(1) as u32,
                            mods,
                        )
                    };
                    if ok == 0 {
                        return Err(format!("WinHttpAddRequestHeaders error {}", unsafe {
                            GetLastError()
                        }));
                    }
                }

                let (opt_ptr, opt_len) = match cur_body {
                    Some(b) => {
                        let len = u32::try_from(b.len()).map_err(|_| "Body too large".to_string())?;
                        (b.as_ptr() as *const c_void, len)
                    }
                    None => (ptr::null(), 0),
                };
                let sent = unsafe {
                    WinHttpSendRequest(req.0, ptr::null(), 0, opt_ptr, opt_len, opt_len, 0)
                };
                if sent == 0 {
                    return Err(format!("WinHttpSendRequest error {}", unsafe {
                        GetLastError()
                    }));
                }
                if unsafe { WinHttpReceiveResponse(req.0, ptr::null_mut()) } == 0 {
                    return Err(format!("WinHttpReceiveResponse error {}", unsafe {
                        GetLastError()
                    }));
                }

                let mut status_code: u32 = 0;
                let mut status_sz: u32 = 4;
                unsafe {
                    let _ = WinHttpQueryHeaders(
                        req.0,
                        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                        ptr::null(),
                        &mut status_code as *mut u32 as *mut c_void,
                        &mut status_sz,
                        ptr::null_mut(),
                    );
                }

                let status = status_code as u16;
                let headers = query_raw_headers(req.0);

                if manual_redirects && matches!(status, 301 | 302 | 303 | 307 | 308) {
                    let Some(loc) = headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                        .map(|(_, v)| v.as_str())
                    else {
                        return Ok(Response {
                            status,
                            headers,
                            req,
                            _conn: conn,
                            _session: session,
                        });
                    };
                    if hop == 10 {
                        return Err("Too many redirects".to_string());
                    }
                    let next_url = crate::hls::resolve_relative_url(&cur_url, loc);
                    let next_parsed = parse_url(&next_url)?;
                    if parsed.https && !next_parsed.https {
                        return Err("Refused HTTPS to HTTP redirect downgrade".to_string());
                    }
                    let same_host = parsed.host.eq_ignore_ascii_case(&next_parsed.host);
                    if !same_host || !crate::vk_api::vk_url_allows_cookie(&next_url) {
                        cur_headers.retain(|(k, _)| {
                            !k.eq_ignore_ascii_case("cookie")
                                && !k.eq_ignore_ascii_case("authorization")
                        });
                    }
                    if matches!(status, 301 | 302 | 303) && cur_method == "POST" {
                        cur_method = "GET";
                        cur_body = None;
                        cur_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                    }
                    cur_url = next_url;
                    continue;
                }

                return Ok(Response {
                    status,
                    headers,
                    req,
                    _conn: conn,
                    _session: session,
                });
            }
            Err("Too many redirects".to_string())
        }
    }

    fn query_raw_headers(h_req: HInternet) -> Vec<(String, String)> {
        let mut needed: u32 = 0;
        let ok = unsafe {
            WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                ptr::null(),
                ptr::null_mut(),
                &mut needed,
                ptr::null_mut(),
            )
        };
        if ok != 0 || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
            return Vec::new();
        }
        let u16_len = (needed as usize).div_ceil(2).min(256 * 1024);
        let mut buf = vec![0u16; u16_len];
        let mut bytes_len = (buf.len() * 2) as u32;
        if unsafe {
            WinHttpQueryHeaders(
                h_req,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                ptr::null(),
                buf.as_mut_ptr() as *mut c_void,
                &mut bytes_len,
                ptr::null_mut(),
            )
        } == 0
        {
            return Vec::new();
        }
        let chars = (bytes_len as usize / 2).min(buf.len());
        let text = String::from_utf16_lossy(&buf[..chars]);
        let mut out = Vec::new();
        for line in text.split("\r\n").skip(1) {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                if matches!(
                    kl.as_str(),
                    "content-type" | "content-length" | "content-range" | "location"
                ) {
                    out.push((kl, v.trim().to_string()));
                }
            }
        }
        out
    }

    // Field drop order is strictly child -> parent: req, _conn, _session.
    pub struct Response {
        status: u16,
        headers: Vec<(String, String)>,
        req: HandleGuard,
        _conn: HandleGuard,
        _session: Arc<HandleGuard>,
    }

    impl Response {
        pub fn status(&self) -> u16 {
            self.status
        }

        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        }

        pub fn into_reader(self) -> Box<dyn std::io::Read + Send + Sync> {
            Box::new(WinHttpReader {
                req: self.req,
                _conn: self._conn,
                _session: self._session,
            })
        }
    }

    struct WinHttpReader {
        req: HandleGuard,
        _conn: HandleGuard,
        _session: Arc<HandleGuard>,
    }

    impl std::io::Read for WinHttpReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let want = buf.len().min(u32::MAX as usize) as u32;
            let mut read_n: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    self.req.0,
                    buf.as_mut_ptr() as *mut c_void,
                    want,
                    &mut read_n,
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                // 12002 = ERROR_WINHTTP_TIMEOUT
                let kind = if err == 12002 {
                    io::ErrorKind::TimedOut
                } else {
                    io::ErrorKind::Other
                };
                return Err(io::Error::new(kind, format!("WinHttpReadData error {err}")));
            }
            Ok(read_n as usize)
        }
    }

    struct ParsedUrl {
        https: bool,
        host: String,
        port: u16,
        path_and_query: String,
    }

    fn parse_url(url: &str) -> Result<ParsedUrl, String> {
        let (https, rest) = if let Some(r) = url
            .get(..8)
            .filter(|s| s.eq_ignore_ascii_case("https://"))
            .and_then(|_| url.get(8..))
        {
            (true, r)
        } else if let Some(r) = url
            .get(..7)
            .filter(|s| s.eq_ignore_ascii_case("http://"))
            .and_then(|_| url.get(7..))
        {
            (false, r)
        } else {
            return Err(format!("Unsupported URL scheme: {url}"));
        };
        let rest = rest.split('#').next().unwrap_or(rest);
        let (authority, path_raw) = match rest.find(['/', '?']) {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err("Invalid URL authority".to_string());
        }
        let default_port = if https { 443 } else { 80 };
        let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
            let Some((h, tail)) = stripped.split_once(']') else {
                return Err("Invalid IPv6 host".to_string());
            };
            let p = if let Some(ps) = tail.strip_prefix(':') {
                ps.parse::<u16>().map_err(|_| "Invalid port".to_string())?
            } else {
                default_port
            };
            (h.to_string(), p)
        } else if let Some((h, ps)) = authority.rsplit_once(':') {
            let p = ps.parse::<u16>().map_err(|_| "Invalid port".to_string())?;
            (h.to_string(), p)
        } else {
            (authority.to_string(), default_port)
        };
        if host.is_empty() {
            return Err("Empty host".to_string());
        }
        let path_and_query = if path_raw.starts_with('?') {
            format!("/{path_raw}")
        } else {
            path_raw.to_string()
        };
        Ok(ParsedUrl {
            https,
            host,
            port,
            path_and_query,
        })
    }

    fn percent_encode_form(out: &mut String, s: &str) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for &b in s.as_bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                    out.push(b as char);
                }
                b' ' => out.push('+'),
                _ => {
                    out.push('%');
                    out.push(HEX[(b >> 4) as usize] as char);
                    out.push(HEX[(b & 0x0F) as usize] as char);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io::Read;
    use std::time::Duration;
    use ureq::tls::{TlsConfig, TlsProvider};

    fn rustls_config() -> TlsConfig {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
        TlsConfig::builder().provider(TlsProvider::Rustls).build()
    }

    #[derive(Clone)]
    pub struct Agent(ureq::Agent);

    impl Agent {
        pub fn new(timeout_secs: u64, follow_redirects: bool) -> Self {
            let mut b = ureq::Agent::config_builder()
                .tls_config(rustls_config())
                .timeout_global(Some(Duration::from_secs(timeout_secs)))
                .max_idle_connections(4)
                .max_idle_connections_per_host(2)
                .http_status_as_error(false);
            if !follow_redirects {
                b = b.max_redirects(0);
            }
            Self(b.build().into())
        }

        pub fn new_streaming() -> Self {
            Self(
                ureq::Agent::config_builder()
                    .tls_config(rustls_config())
                    .accept_encoding(ureq::config::AutoHeaderValue::None)
                    .timeout_global(None)
                    .timeout_connect(Some(Duration::from_secs(10)))
                    .timeout_send_request(Some(Duration::from_secs(10)))
                    .timeout_recv_response(Some(Duration::from_secs(12)))
                    .timeout_per_read(Some(Duration::from_secs(15)))
                    .max_idle_connections(2)
                    .max_idle_connections_per_host(2)
                    .http_status_as_error(false)
                    .build()
                    .into(),
            )
        }

        pub fn new_segment() -> Self {
            Self(
                ureq::Agent::config_builder()
                    .tls_config(rustls_config())
                    .accept_encoding(ureq::config::AutoHeaderValue::None)
                    .timeout_global(Some(Duration::from_secs(15)))
                    .timeout_connect(Some(Duration::from_secs(8)))
                    .max_idle_connections(4)
                    .max_idle_connections_per_host(2)
                    .http_status_as_error(false)
                    .build()
                    .into(),
            )
        }

        pub fn get(&self, url: &str) -> Request {
            Request {
                agent: self.0.clone(),
                method: "GET",
                url: url.to_string(),
                headers: Vec::new(),
                no_redirects: false,
            }
        }

        pub fn post(&self, url: &str) -> Request {
            Request {
                agent: self.0.clone(),
                method: "POST",
                url: url.to_string(),
                headers: Vec::new(),
                no_redirects: false,
            }
        }
    }

    pub struct Request {
        agent: ureq::Agent,
        method: &'static str,
        url: String,
        headers: Vec<(String, String)>,
        no_redirects: bool,
    }

    impl Request {
        pub fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        pub fn no_redirects(mut self) -> Self {
            self.no_redirects = true;
            self
        }

        pub fn call(self) -> Result<Response, String> {
            let mut req = if self.method == "POST" {
                return self.send_str("");
            } else {
                self.agent.get(&self.url)
            };
            if self.no_redirects {
                req = req.config().max_redirects(0).build();
            }
            for (k, v) in &self.headers {
                req = req.header(k, v);
            }
            req.call().map(Response).map_err(|e| e.to_string())
        }

        pub fn send_form<'a>(
            self,
            form: impl IntoIterator<Item = (&'a str, &'a str)>,
        ) -> Result<Response, String> {
            let mut req = self.agent.post(&self.url);
            if self.no_redirects {
                req = req.config().max_redirects(0).build();
            }
            for (k, v) in &self.headers {
                req = req.header(k, v);
            }
            req.send_form(form).map(Response).map_err(|e| e.to_string())
        }

        pub fn send_str(self, body: &str) -> Result<Response, String> {
            let mut req = self.agent.post(&self.url);
            if self.no_redirects {
                req = req.config().max_redirects(0).build();
            }
            for (k, v) in &self.headers {
                req = req.header(k, v);
            }
            req.send(body).map(Response).map_err(|e| e.to_string())
        }
    }

    pub struct Response(ureq::http::Response<ureq::Body>);

    impl Response {
        pub fn status(&self) -> u16 {
            self.0.status().as_u16()
        }

        pub fn header(&self, name: &str) -> Option<&str> {
            self.0.headers().get(name).and_then(|v| v.to_str().ok())
        }

        pub fn into_reader(self) -> Box<dyn Read + Send + Sync> {
            Box::new(self.0.into_body().into_reader())
        }
    }
}

pub use imp::{Agent, Response};

pub fn shared_api_agent() -> &'static Agent {
    static AGENT: std::sync::OnceLock<Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| Agent::new(15, false))
}

pub fn shared_get_agent() -> &'static Agent {
    static AGENT: std::sync::OnceLock<Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| Agent::new(10, true))
}
