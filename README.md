# Wirect

A small Rust service for redirecting one domain to another while preserving the path and query string.

## Configuration

Set these environment variables:

```env
NEW_DOMAIN=https://newdomain.com
HOST=0.0.0.0
PORT=8080
```

Notes:

- `NEW_DOMAIN` must be an `http` or `https` origin with no path, query, fragment, or user info. A trailing slash is removed. Example: `https://newdomain.com`.
- `HOST` is optional. If omitted, the server uses `0.0.0.0`. IPv6 addresses such as `::` are accepted.
- `PORT` is optional. If omitted, the server uses port `8080`.

## Run

```bash
cargo run
```

## Behavior

- `GET /health` returns `200 OK` with the body `OK`.
- `HEAD /health` returns `200 OK` with an empty body.
- Any other request is redirected with HTTP `308 Permanent Redirect`.
- The original path and query string are preserved.
- On `SIGTERM` or Ctrl-C the process stops accepting connections and drains in-flight requests.

## Example

```bash
curl -I \
  "http://127.0.0.1:8080/blog/post?id=42"
```

Expected response:

```text
HTTP/1.1 308 Permanent Redirect
location: https://newdomain.com/blog/post?id=42
```

## Docker

Build image locally:

```bash
podman build -t cecep31/wirect:latest .
```

Pull image:

```bash
podman pull cecep31/wirect:latest
```

Run container:

```bash
podman run --rm -p 8080:8080 -e NEW_DOMAIN=https://newdomain.com cecep31/wirect:latest
```

The image runs as a non-root user. Its health check runs `wirect --healthcheck`, which requests `GET /health` on the local port.
