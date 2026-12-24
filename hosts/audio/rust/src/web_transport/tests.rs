// SPDX-License-Identifier: AGPL-3.0-or-later
//! Against a server of this test's own on 127.0.0.1: the C++ transport and this one asked the same (what each answers
//! and what the server was asked), then the limits, which the C++ mostly does not have.

use super::*;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

#[path = "../../../../../core/test-support/recorded.rs"]
mod recorded;
/// What the C++ answered, over this system's own HTTP; it is built and asked only with OSCAIRN_ORACLE set.
static CPP: recorded::Recorded = recorded::Recorded::new(if cfg!(target_os = "macos") {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/web_transport-macos.txt")
} else {
    concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recorded/web_transport-linux.txt")
});

type Log = Arc<Mutex<Vec<String>>>;

struct Server {
    base: String,
    log: Log,
}

fn file() -> Vec<u8> {
    (0..100_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

fn serve(mut to: TcpStream, log: &Log) -> std::io::Result<()> {
    let mut request = Vec::new();
    let mut byte = [0];
    while !request.ends_with(b"\r\n\r\n") {
        to.read_exact(&mut byte)?;
        request.push(byte[0]);
    }
    let request = String::from_utf8_lossy(&request).into_owned();
    let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
    let field = |name: &str| request.lines().find_map(|l| l.split_once(": ").filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.to_owned()));
    let range = field("Range");
    log.lock().unwrap().push(format!("{path} range {range:?} cookie {:?}", field("Cookie")));
    let from: usize = range.and_then(|r| r.strip_prefix("bytes=")?.strip_suffix('-')?.parse().ok()).unwrap_or(0);
    let file = file();
    let mut send = |head: &str, length: usize, body: &[u8]| {
        to.write_all(format!("HTTP/1.1 {head}\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n").as_bytes())?;
        to.write_all(body)
    };
    match path.as_str() {
        "/file" if from > 0 => {
            let rest = &file[from..];
            send(&format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{}", file.len() - 1, file.len()), rest.len(), rest)?
        }
        "/file" | "/whole" | "/hop/0" => send("200 OK\r\nSet-Cookie: a=b", file.len(), &file)?, // "/whole" knows no ranges
        "/large" => send("200 OK", 9 << 20, &vec![7; 9 << 20])?,
        "/empty" => send("200 OK", 0, b"")?,
        "/missing" => send("404 Not Found", 7, b"nothing")?,
        "/broken" => send("503 Service Unavailable", 0, b"")?,
        "/headers" => send(&format!("200 OK\r\nX-Long: {}", "x".repeat(4000)), 2, b"ok")?,
        "/silent" => std::thread::sleep(Duration::from_secs(30)),
        "/drip" => {
            send("200 OK", 1000, b"")?;
            for _ in 0..300 {
                to.write_all(b".")?;
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        to if to.starts_with("/to/") => send(&format!("302 Found\r\nLocation: {}", &to[4..]), 0, b"")?,
        _ => {
            let left: u32 = path.strip_prefix("/hop/").and_then(|n| n.parse().ok()).unwrap_or(0);
            send(&format!("302 Found\r\nLocation: /hop/{}", left.saturating_sub(1)), 3, b"hop")?
        }
    }
    Ok(())
}

fn server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let base = format!("http://{}", listener.local_addr().expect("its address"));
    let log = Log::default();
    let kept = log.clone();
    std::thread::spawn(move || {
        for to in listener.incoming().flatten() {
            let log = kept.clone();
            std::thread::spawn(move || serve(to, &log)); // a client that stops early ends it with an error
        }
    });
    Server { base, log }
}

static ORACLE: LazyLock<PathBuf> = LazyLock::new(|| {
    let audio = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| audio.join("rust/target"), PathBuf::from);
    std::fs::create_dir_all(&target).expect("the target directory");
    let out = target.join("web-transport-oracle");
    let mut build = Command::new(std::env::var("CXX").unwrap_or_else(|_| "c++".into()));
    build.args(["-std=c++20", "-O0", "-pthread", "-I"]).arg(&audio).arg("-I").arg(audio.join("../../core/control/include"));
    build.arg(audio.join("web_transport_oracle.cpp"));
    if cfg!(target_os = "macos") {
        build.arg("-fobjc-arc").arg(audio.join("WebTransport_mac.mm")).args(["-framework", "Foundation"]);
    } else {
        build.arg(audio.join("WebTransport.cpp")).arg("-lcurl");
    }
    let built = build.arg("-o").arg(&out).output().expect("runs the C++ compiler");
    assert!(built.status.success(), "the oracle does not build:\n{}{}", String::from_utf8_lossy(&built.stdout), String::from_utf8_lossy(&built.stderr));
    out
});

/// One GET, as web_transport_oracle.cpp prints it.
fn ours(url: &str, from: u64, stop: bool) -> String {
    let (mut seen, mut body) = (-1, String::new());
    let got = transport().expect("a transport")(url, from, &mut |status, data| {
        assert!(!stop || seen == -1, "the sink is called again after it stopped");
        seen = status;
        if !stop {
            data.iter().for_each(|b| write!(body, "{b:02x}").unwrap());
        }
        !stop
    });
    match got {
        Ok(status) => format!("{status} seen {seen} body {body}"),
        Err(e) => format!("error {e}"),
    }
}

fn theirs(url: &str, from: u64, stop: bool) -> String {
    let out = Command::new(&*ORACLE).args([url, &from.to_string()]).args(stop.then_some("stop")).output().expect("runs the oracle");
    assert!(out.status.success(), "the oracle fails for {url}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).expect("the oracle's output is UTF-8")
}

/// An answer, a long body as its length and hash, and what the server was asked for it.
fn summary(answer: &str, server: &Server) -> String {
    let asked = std::mem::take(&mut *server.log.lock().unwrap()).join("\n");
    match answer.split_once(" body ") {
        Some((status, body)) if body.len() > 1000 => format!("{status} body of {} {:016x}\n{asked}", body.len(), recorded::hash(body.as_bytes())),
        _ => format!("{}\n{asked}", answer.replace(&server.base, "BASE")),
    }
}

#[test]
fn every_answer_matches_the_cpp() {
    let server = server();
    // What the test's server answers, so both being wrong the same way is seen too.
    let cases = [
        ("/file", 0, false, "200 seen 200 body "),
        ("/file", 60_000, false, "206 seen 206 body "),
        ("/whole", 60_000, false, "200 seen 200 body "),
        ("/large", 0, false, "200 seen 200 body "),
        ("/file", 0, true, "200 seen 200 body "),
        ("/large", 0, true, "200 seen 200 body "),
        ("/empty", 0, false, "200 seen -1 body "),
        ("/missing", 0, false, "404 seen 404 body 6e6f7468696e67"),
        ("/missing", 0, true, "404 seen 404 body "),
        ("/broken", 0, false, "503 seen -1 body "),
        ("/hop/5", 0, false, "200 seen 200 body "),
        ("/hop/5", 10, false, "200 seen 200 body "),
        ("/hop/6", 0, false, ""),
    ];
    for (path, from, stop, start) in cases {
        let url = format!("{}{path}", server.base);
        let want = CPP.text(format!("{path} {from} {stop}"), || summary(&theirs(&url, from, stop), &server));
        let got = ours(&url, from, stop);
        assert!(got.starts_with(start), "{path}: {got:.300}");
        assert_eq!(summary(&got, &server), want, "{path} from {from}, stop {stop}");
    }
    let whole: String = file().iter().fold(String::new(), |mut s, b| {
        write!(s, "{b:02x}").unwrap();
        s
    });
    assert_eq!(ours(&format!("{}/file", server.base), 60_000, false), format!("206 seen 206 body {}", &whole[120_000..]));
}

#[test]
fn an_unreachable_server_and_a_bad_address_fail_as_the_cpp_does() {
    let closed = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port");
    let port = closed.port().to_string();
    for url in [format!("http://{closed}/x"), format!("https://{closed}/x"), "http://".into(), "https://no such host/".into()] {
        let got = ours(&url, 0, false);
        assert!(got.starts_with(&format!("error cannot reach {url}")), "{got}");
        let any_port = |text: &str| text.replace(&port, "PORT");
        assert_eq!(any_port(&got), CPP.text(any_port(&url), || any_port(&theirs(&url, 0, false))));
    }
}

/// A fetch within `limits`: how it ended, and how many bytes reached the sink.
fn limited(url: &str, from: u64, limits: &Limits) -> (Result<i32, String>, usize) {
    let mut body = 0;
    let got = fetch(
        url,
        from,
        &mut |_, data| {
            body += data.len();
            true
        },
        limits,
    );
    (got, body)
}

#[track_caller]
fn refused(got: (Result<i32, String>, usize), why: &str) {
    let e = got.0.expect_err("refused");
    assert!(e.contains(why), "{e}");
}

#[test]
fn only_web_addresses_are_fetched() {
    let long = format!("http://127.0.0.1/{}", "x".repeat(LIMITS.url));
    refused(limited(&long, 0, &LIMITS), "too long");
    for url in ["file:///etc/hosts", "ftp://127.0.0.1/", "data:,x", "", "http", "://", "http://a/\0", "http://a/\r\nX: y"] {
        refused(limited(url, 0, &LIMITS), "not an http:// or https:// address");
    }
    let server = server();
    let ftp = TcpListener::bind("127.0.0.1:0").expect("a local port");
    ftp.set_nonblocking(true).expect("nonblocking");
    for to in ["file:///etc/hosts".into(), "data:text/plain,x".into(), format!("ftp://{}/x", ftp.local_addr().expect("its address"))] {
        let got = limited(&format!("{}/to/{to}", server.base), 0, &Limits { idle: 2, ..LIMITS });
        assert!(got.0.is_err() && got.1 == 0, "a redirect to {to}: {got:?}");
    }
    assert!(ftp.accept().is_err(), "the redirect to ftp:// is not followed");
}

#[test]
fn a_body_past_the_limit_is_refused() {
    let server = server();
    let url = |path: &str| format!("{}{path}", server.base);
    let limits = |body| Limits { body, ..LIMITS };
    assert_eq!(limited(&url("/file"), 0, &limits(100_000)), (Ok(200), 100_000));
    let got = limited(&url("/file"), 0, &limits(99_999));
    assert!(got.1 <= 99_999, "{got:?}");
    refused(got, TOO_LARGE);
    // What was fetched before counts when the server continues it, and not when it starts over.
    assert_eq!(limited(&url("/file"), 60_000, &limits(100_000)), (Ok(206), 40_000));
    refused(limited(&url("/file"), 60_000, &limits(99_999)), TOO_LARGE);
    assert_eq!(limited(&url("/whole"), 60_000, &limits(100_000)), (Ok(200), 100_000));
    refused(limited(&url("/file"), 1001, &limits(1000)), TOO_LARGE);
}

#[test]
fn headers_past_the_limit_are_refused() {
    let server = server();
    let limits = |headers| Limits { headers, ..LIMITS };
    assert_eq!(limited(&format!("{}/headers", server.base), 0, &limits(5000)), (Ok(200), 2));
    let got = limited(&format!("{}/headers", server.base), 0, &limits(4000));
    assert_eq!(got.1, 0);
    refused(got, TOO_MANY_HEADERS);
    // Each redirect's count too: about 60 bytes an answer.
    assert_eq!(limited(&format!("{}/hop/1", server.base), 0, &limits(250)).0, Ok(200));
    refused(limited(&format!("{}/hop/5", server.base), 0, &limits(250)), TOO_MANY_HEADERS);
}

#[test]
fn a_server_that_stalls_or_drips_does_not_hold_the_fetch() {
    let server = server();
    let start = Instant::now();
    assert!(limited(&format!("{}/silent", server.base), 0, &Limits { idle: 1, ..LIMITS }).0.is_err());
    // A byte now and then is not idle; the time in all ends it.
    let (_, body) = limited(&format!("{}/drip", server.base), 0, &Limits { whole: 2, ..LIMITS });
    assert!(body < 1000);
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
}

fn openssl(folder: &Path, args: &str) {
    let out = Command::new("openssl").args(args.split(' ')).current_dir(folder).output().expect("runs openssl");
    assert!(out.status.success(), "openssl {args}: {}", String::from_utf8_lossy(&out.stderr));
}

/// `openssl s_server` for localhost, which answers any GET with a page of its own.
struct Secure {
    process: Child,
    port: u16,
}

impl Drop for Secure {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Serves `name`.pem and `name`.key of `folder`, once a client that trusts `authority` has seen it answer.
fn secure(folder: &Path, name: &str, authority: &Path) -> Secure {
    let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
    let server = format!("s_server -www -accept {port} -cert {name}.pem -key {name}.key");
    let process = Command::new("openssl").args(server.split(' ')).current_dir(folder).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let secure = Secure { process: process.expect("runs openssl"), port };
    let start = Instant::now();
    loop {
        let client =
            Command::new("openssl").args(["s_client", "-connect", &format!("127.0.0.1:{port}"), "-CAfile"]).arg(authority).stdin(Stdio::null()).output();
        // An expired certificate still shows the server is up: its chain is this authority's.
        let said = String::from_utf8_lossy(&client.expect("runs openssl").stdout).into_owned();
        if said.contains("Verify return code: 0 (ok)") || said.contains("Verify return code: 10 ") {
            return secure;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "the HTTPS server does not answer: {said}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn scratch(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("oscairn-web-transport-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("a scratch folder");
    folder
}

#[track_caller]
fn not_reached(url: &str) {
    let got = limited(url, 0, &LIMITS);
    assert!(got.0.is_err() && got.1 == 0, "{url}: {got:?}");
    assert_eq!(ours(url, 0, false), theirs(url, 0, false));
}

#[test]
fn a_certificate_the_system_does_not_trust_is_refused() {
    let folder = scratch("unknown");
    openssl(&folder, "req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost -keyout own.key -out own.pem");
    let server = secure(&folder, "own", &folder.join("own.pem"));
    not_reached(&format!("https://localhost:{}/", server.port));
    std::fs::remove_dir_all(folder).expect("removes the scratch folder");
}

/// Where the system trusts a test authority: OSCAIRN_TEST_CA names a folder with its ca.pem and ca.key, as for
/// control-repository-web (core/control/tests/repository.py).
#[test]
fn a_trusted_certificate_is_accepted_for_its_name_and_dates_alone() {
    let Some(ca) = std::env::var_os("OSCAIRN_TEST_CA").map(PathBuf::from) else {
        println!("OSCAIRN_TEST_CA not set; a trusted certificate, a wrong host name and an expired one not checked");
        return;
    };
    let folder = scratch("trusted");
    for file in ["ca.pem", "ca.key"] {
        std::fs::copy(ca.join(file), folder.join(file)).expect("the test authority");
    }
    std::fs::write(folder.join("ext"), "subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n").expect("writes");
    for (name, days) in [("good", 2), ("expired", -1)] {
        openssl(&folder, &format!("req -new -newkey rsa:2048 -nodes -subj /CN=localhost -keyout {name}.key -out {name}.csr"));
        openssl(&folder, &format!("x509 -req -days {days} -set_serial {} -in {name}.csr -CA ca.pem -CAkey ca.key -extfile ext -out {name}.pem", days + 9));
    }
    let good = secure(&folder, "good", &folder.join("ca.pem"));
    let got = limited(&format!("https://localhost:{}/", good.port), 0, &LIMITS);
    assert!(got.0 == Ok(200) && got.1 > 0, "a trusted certificate: {got:?}");
    not_reached(&format!("https://127.0.0.1:{}/", good.port));
    let expired = secure(&folder, "expired", &folder.join("ca.pem"));
    not_reached(&format!("https://localhost:{}/", expired.port));
    std::fs::remove_dir_all(folder).expect("removes the scratch folder");
}

#[test]
fn a_server_that_never_answers_the_tls_handshake_does_not_hold_the_fetch() {
    let server = server(); // plain HTTP: it waits for a request's end, which a TLS hello does not have
    let start = Instant::now();
    let got = limited(&server.base.replace("http:", "https:"), 0, &Limits { idle: 1, ..LIMITS });
    assert!(got.0.is_err() && got.1 == 0, "{got:?}");
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
}
