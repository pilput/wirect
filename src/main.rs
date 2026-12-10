use http_body_util::Full;
use hyper::{
    Method, Request, Response, StatusCode, Uri,
    body::{Bytes, Incoming},
    header::LOCATION,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
};
use std::{
    convert::Infallible,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;

const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(15);

// ---------- Config ----------

/// Validates NEW_DOMAIN and returns it without a trailing slash,
/// e.g. "https://newdomain.com/" -> "https://newdomain.com".
fn parse_new_domain(raw: &str) -> Result<String, String> {
    let raw = raw.trim().trim_end_matches('/');
    let uri: Uri = raw
        .parse()
        .map_err(|_| format!("NEW_DOMAIN is not a valid URL: {raw}"))?;

    let scheme_ok = matches!(uri.scheme_str(), Some("http" | "https"));
    let authority = uri.authority().map(|a| a.as_str()).unwrap_or("");
    let only_origin = uri.path() == "/" && uri.query().is_none() && !raw.contains('#');

    if !scheme_ok || authority.is_empty() || authority.contains('@') || !only_origin {
        return Err(format!(
            "NEW_DOMAIN must look like https://example.com (no path, query, or user info), got: {raw}"
        ));
    }
    Ok(raw.to_string())
}

/// Reads HOST and PORT from the environment (defaults: 0.0.0.0:8080).
fn bind_addr() -> Result<SocketAddr, String> {
    let host = std::env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into());
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".into());

    let ip: IpAddr = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .map_err(|_| format!("HOST must be an IP address, got: {host}"))?;
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|_| format!("PORT must be a number from 0 to 65535, got: {port}"))?;

    Ok(SocketAddr::new(ip, port))
}

// ---------- HTTP ----------

fn respond(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from_static(body.as_bytes())));
    *response.status_mut() = status;
    response
}

fn route(base_url: &str, method: &Method, uri: &Uri) -> Response<Full<Bytes>> {
    if uri.path() == "/health" && matches!(*method, Method::GET | Method::HEAD) {
        let body = if *method == Method::HEAD { "" } else { "OK" };
        return respond(StatusCode::OK, body);
    }

    let location = match uri.query() {
        Some(query) if !query.is_empty() => format!("{base_url}{}?{query}", uri.path()),
        _ => format!("{base_url}{}", uri.path()),
    };

    match location.parse() {
        Ok(value) => {
            let mut response = respond(StatusCode::PERMANENT_REDIRECT, "");
            response.headers_mut().insert(LOCATION, value);
            println!("{method} {uri} -> 308 {location}");
            response
        }
        Err(_) => respond(StatusCode::BAD_REQUEST, "invalid request URI"),
    }
}

async fn handle(
    base_url: Arc<str>,
    req: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    Ok(route(&base_url, req.method(), req.uri()))
}

// ---------- Server ----------

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("failed to listen for SIGTERM");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve(listener: TcpListener, base_url: Arc<str>) {
    let graceful = GracefulShutdown::new();
    let mut shutdown = std::pin::pin!(shutdown_signal());

    loop {
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(err) => {
                    eprintln!("failed to accept connection: {err}");
                    continue;
                }
            },
            _ = &mut shutdown => break,
        };

        let base_url = Arc::clone(&base_url);
        let service = service_fn(move |req| handle(Arc::clone(&base_url), req));
        let conn = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(HEADER_READ_TIMEOUT)
            .serve_connection(TokioIo::new(stream), service);
        let conn = graceful.watch(conn);

        tokio::spawn(async move {
            if let Err(err) = conn.await {
                eprintln!("connection error: {err}");
            }
        });
    }

    eprintln!("shutting down, waiting for open connections...");
    tokio::select! {
        _ = graceful.shutdown() => {}
        _ = tokio::time::sleep(SHUTDOWN_GRACE) => eprintln!("grace period elapsed, exiting"),
    }
}

// ---------- Healthcheck (used by Docker HEALTHCHECK) ----------

/// Sends `GET /health` to the local server and expects a 200.
fn healthcheck() -> Result<(), String> {
    let mut addr = bind_addr()?;
    if addr.ip().is_unspecified() {
        addr.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }

    let timeout = Duration::from_secs(2);
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .map_err(|e| e.to_string())?;

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| e.to_string())?;

    if response.starts_with("HTTP/1.1 200") {
        Ok(())
    } else {
        Err("unexpected response".into())
    }
}

// ---------- Main ----------

fn exit_with(msg: impl std::fmt::Display) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    if std::env::args().any(|arg| arg == "--healthcheck") {
        match healthcheck() {
            Ok(()) => std::process::exit(0),
            Err(err) => exit_with(format!("healthcheck failed: {err}")),
        }
    }

    let new_domain = std::env::var("NEW_DOMAIN")
        .unwrap_or_else(|_| exit_with("NEW_DOMAIN must be set in .env or environment"));
    let base_url: Arc<str> = parse_new_domain(&new_domain)
        .unwrap_or_else(|err| exit_with(err))
        .into();
    let addr = bind_addr().unwrap_or_else(|err| exit_with(err));

    let listener = TcpListener::bind(addr)
        .await
        .unwrap_or_else(|err| exit_with(format!("failed to bind {addr}: {err}")));

    println!("Starting redirect server on http://{addr}");
    println!("Redirecting all incoming requests to {base_url}");

    serve(listener, base_url).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(base: &str, path: &str) -> Response<Full<Bytes>> {
        route(base, &Method::GET, &path.parse().unwrap())
    }

    fn location(response: &Response<Full<Bytes>>) -> &str {
        response.headers()[LOCATION].to_str().unwrap()
    }

    #[test]
    fn redirects_with_path_and_query() {
        let response = get("https://new.com", "/blog/post?id=42");
        assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(location(&response), "https://new.com/blog/post?id=42");
    }

    #[test]
    fn drops_empty_query() {
        assert_eq!(location(&get("https://new.com", "/blog?")), "https://new.com/blog");
    }

    #[test]
    fn health_returns_ok() {
        let uri = "/health".parse().unwrap();
        assert_eq!(get("https://new.com", "/health").status(), StatusCode::OK);
        assert_eq!(
            route("https://new.com", &Method::HEAD, &uri).status(),
            StatusCode::OK
        );
        assert_eq!(
            route("https://new.com", &Method::POST, &uri).status(),
            StatusCode::PERMANENT_REDIRECT
        );
    }

    #[test]
    fn accepts_valid_domains() {
        for (input, expected) in [
            ("https://example.com", "https://example.com"),
            ("https://example.com/", "https://example.com"),
            ("http://example.com:8443", "http://example.com:8443"),
            ("https://[::1]:8443", "https://[::1]:8443"),
        ] {
            assert_eq!(parse_new_domain(input).unwrap(), expected, "{input}");
        }
    }

    #[test]
    fn rejects_invalid_domains() {
        for input in [
            "",
            "example.com",
            "ftp://example.com",
            "https://example.com/app",
            "https://example.com?x=1",
            "https://example.com#top",
            "https://user:pass@example.com",
        ] {
            assert!(parse_new_domain(input).is_err(), "{input}");
        }
    }
}
