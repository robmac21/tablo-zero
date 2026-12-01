//! Blocking network work, run as a child process of the UI.
//! Talks to the Tablo's local API on port 8887, signing each request the way
//! Tablo's own app does (see sign.rs). No account login is needed.
//!
//! Output lines (tab separated):
//!   ip   <address> <name>          from --discover
//!   item <path> <label> <value>    from --channels / --recordings
//!   url  <playlist_url>            from --watch
//!   now  <channel_path> <end> <title>  from --nowplaying (end: unix seconds)
//!   err  <message>                 on failure

use crate::json::{self, Value};
use crate::sign;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::time::Duration;

const API_PORT: u16 = 8887;

pub fn main(args: &[String]) -> i32 {
    let result = match args[0].as_str() {
        "--discover" => discover(),
        "--channels" => arg(args, 1).and_then(channels),
        "--recordings" => arg(args, 1).and_then(recordings),
        "--nowplaying" => arg(args, 1).and_then(now_playing),
        "--watch" => match (arg(args, 1), arg(args, 2)) {
            (Ok(ip), Ok(path)) => watch(ip, path),
            (Err(e), _) | (_, Err(e)) => Err(e),
        },
        other => Err(format!("unknown option {other}")),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            println!("err\t{}", clean(&e));
            1
        }
    }
}

fn arg(args: &[String], i: usize) -> Result<&str, String> {
    args.get(i).map(|s| s.as_str()).ok_or_else(|| "missing argument".to_string())
}

/// Tabs and newlines would break the line protocol.
fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

// ---------------------------------------------------------------- discovery

/// Finds the Tablo by trying port 8885 on every address of the local /24,
/// then confirming with /server/info.
fn discover() -> Result<(), String> {
    let me = local_ipv4().ok_or("Not connected to a network")?;
    let o = me.octets();
    let (tx, rx) = mpsc::channel();
    for n in 1..=254u8 {
        if n == o[3] {
            continue;
        }
        let ip = Ipv4Addr::new(o[0], o[1], o[2], n);
        let tx = tx.clone();
        let spawned = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || {
            let addr = SocketAddr::new(IpAddr::V4(ip), API_PORT);
            if TcpStream::connect_timeout(&addr, Duration::from_millis(700)).is_ok() {
                let _ = tx.send(ip);
            }
        });
        if spawned.is_err() {
            break;
        }
    }
    drop(tx);
    // Ends once every probe thread has finished and dropped its sender.
    let candidates: Vec<Ipv4Addr> = rx.iter().collect();
    for ip in candidates {
        let s = ip.to_string();
        if let Ok(info) = get_json(&s, "/server/info") {
            if info.get("server_id").is_some() || info.get("local_address").is_some() {
                let name = info["name"].as_str().unwrap_or("Tablo");
                println!("ip\t{s}\t{}", clean(name));
                return Ok(());
            }
        }
    }
    Err(format!("No Tablo answered on {}.{}.{}.x", o[0], o[1], o[2]))
}

fn local_ipv4() -> Option<Ipv4Addr> {
    // Connecting a UDP socket sends nothing; it just picks the outgoing interface.
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

// ---------------------------------------------------------------- channels

fn channels(ip: &str) -> Result<(), String> {
    let paths = path_list(&get_json(ip, "/guide/channels")?);
    let mut rows: Vec<(u64, u64, String, String)> = Vec::new();
    for v in batch(ip, &paths)? {
        let Some(path) = v["path"].as_str() else { continue };
        let c = &v["channel"];
        let call = c["call_sign"].as_str().unwrap_or("?");
        let label = match c["network"].as_str() {
            Some(net) if !net.is_empty() && net != call => format!("{call} · {net}"),
            _ => call.to_string(),
        };
        let major = c["major"].as_u64().unwrap_or(0);
        let minor = c["minor"].as_u64().unwrap_or(0);
        rows.push((major, minor, path.to_string(), label));
    }
    if rows.is_empty() {
        return Err("The Tablo has no channels set up".into());
    }
    rows.sort_by_key(|r| (r.0, r.1));
    for (major, minor, path, label) in rows {
        println!("item\t{path}\t{}\t{major}.{minor}", clean(&label));
    }
    Ok(())
}

// ---------------------------------------------------------------- recordings

fn recordings(ip: &str) -> Result<(), String> {
    let paths = path_list(&get_json(ip, "/recordings/airings")?);
    let mut rows: Vec<(String, String, String, String)> = Vec::new();
    for v in batch(ip, &paths)? {
        let Some(path) = v["path"].as_str() else { continue };
        let ad = &v["airing_details"];
        let show = ad["show_title"]
            .as_str()
            .or(v["movie_airing"]["title"].as_str())
            .unwrap_or("Recording");
        let label = match v["episode"]["title"].as_str() {
            Some(ep) if !ep.is_empty() => format!("{show}: {ep}"),
            _ => show.to_string(),
        };
        let when = ad["datetime"].as_str().unwrap_or("").to_string();
        let mut value = when.chars().take(10).collect::<String>();
        match v["video_details"]["state"].as_str() {
            Some("recording") => value = "recording".into(),
            Some("failed") => continue,
            _ => {}
        }
        rows.push((when, path.to_string(), label, value));
    }
    if rows.is_empty() {
        return Err("No recordings yet".into());
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0)); // newest first
    for (_, path, label, value) in rows {
        println!("item\t{path}\t{}\t{value}", clean(&label));
    }
    Ok(())
}

// ---------------------------------------------------------------- now playing

/// What's on each channel right now, from the guide the Tablo keeps itself.
///
/// The Tablo has no "on now" query: /guide/airings lists every upcoming
/// airing (about 10,000), in start-time order. So we read details from the
/// front in batches and stop once a whole batch starts in the future. A cap
/// keeps this bounded even if the order ever changes.
fn now_playing(ip: &str) -> Result<(), String> {
    const CHUNK: usize = 50;
    const MAX_CHUNKS: usize = 60; // one request at a time, never in parallel
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let paths = path_list(&get_json(ip, "/guide/airings")?);
    let mut on_now: std::collections::BTreeMap<String, (i64, String)> = Default::default();
    for chunk in paths.chunks(CHUNK).take(MAX_CHUNKS) {
        let mut earliest = i64::MAX;
        for v in batch(ip, chunk)? {
            let ad = &v["airing_details"];
            let Some(start) = ad["datetime"].as_str().and_then(parse_utc) else { continue };
            earliest = earliest.min(start);
            let end = start + ad["duration"].as_u64().unwrap_or(0) as i64;
            let (Some(ch), Some(title)) = (ad["channel_path"].as_str(), ad["show_title"].as_str()) else {
                continue;
            };
            if start <= now && now < end {
                on_now.insert(ch.to_string(), (end, title.to_string()));
            }
        }
        if earliest > now {
            break; // everything from here on starts later
        }
    }
    for (ch, (end, title)) in on_now {
        println!("now\t{ch}\t{end}\t{}", clean(&title));
    }
    Ok(())
}

/// "2026-12-01T06:30Z" (or with seconds) to unix seconds.
fn parse_utc(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':').map(|x| x.split('.').next().unwrap_or("0").parse::<i64>());
    let (hh, mm) = (t.next()?.ok()?, t.next()?.ok()?);
    let ss = t.next().and_then(|x| x.ok()).unwrap_or(0);
    // days_from_civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(test)]
mod tests {
    use super::parse_utc;

    #[test]
    fn guide_times() {
        assert_eq!(parse_utc("1970-01-01T00:00Z"), Some(0));
        assert_eq!(parse_utc("2026-12-01T06:30Z"), Some(1_796_106_600)); // matches the Tablo's own "T1796106600"
        assert_eq!(parse_utc("2026-12-01T06:30:15Z"), Some(1_796_106_615));
        assert_eq!(parse_utc("2024-02-29T12:00Z"), Some(1_709_208_000));
        assert_eq!(parse_utc("garbage"), None);
    }
}

// ---------------------------------------------------------------- watch

/// The body Tablo's iOS app sends to start a stream.
const WATCH_BODY: &str = r#"{"bandwidth":null,"extra":{"limitedAdTracking":1,"deviceOSVersion":"16.6","lang":"en_US","height":1080,"deviceId":"00000000-0000-0000-0000-000000000000","width":1920,"deviceModel":"iPhone10,1","deviceMake":"Apple","deviceOS":"iOS"},"device_id":"cardputer-zero","platform":"ios"}"#;

fn watch(ip: &str, path: &str) -> Result<(), String> {
    let body = request(ip, "POST", &format!("{path}/watch"), "lh", WATCH_BODY.as_bytes())?;
    let v = json::parse(&body).map_err(|_| "Tablo sent an unreadable reply")?;
    match v["playlist_url"].as_str() {
        Some(url) => {
            println!("url\t{url}");
            Ok(())
        }
        None => Err(v["error"]["description"]
            .as_str()
            .or(v["error"].as_str())
            .unwrap_or("No stream: all tuners may be busy")
            .to_string()),
    }
}

// ---------------------------------------------------------------- HTTP

fn path_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// POST /batch returns an object keyed by path; null for missing ones.
fn batch(ip: &str, paths: &[String]) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for chunk in paths.chunks(50) {
        let body = json::string_array(chunk);
        let reply = request(ip, "POST", "/batch", "", body.as_bytes())?;
        let v = json::parse(&reply).map_err(|_| "Bad batch reply")?;
        for p in chunk {
            if let Some(x) = v.get(p) {
                if !x.is_null() {
                    out.push(x.clone());
                }
            }
        }
    }
    Ok(out)
}

fn get_json(ip: &str, path: &str) -> Result<Value, String> {
    let body = request(ip, "GET", path, "", b"")?;
    json::parse(&body).map_err(|_| format!("Unreadable reply for {path}"))
}

/// Minimal HTTP/1.1 client: plain HTTP on the LAN, Connection: close.
/// Every request is signed; `query` (e.g. "lh") is not part of the signature.
fn request(ip: &str, method: &str, path: &str, query: &str, body: &[u8]) -> Result<Vec<u8>, String> {
    let addr: SocketAddr =
        format!("{ip}:{API_PORT}").parse().map_err(|_| format!("Bad Tablo address {ip}"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("Can't reach the Tablo at {ip} ({e})"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(20)));
    let (auth, date) = sign::headers(method, path, body);
    let target = if query.is_empty() { path.to_string() } else { format!("{path}?{query}") };
    let content_type = if method == "POST" && path != "/batch" {
        "application/x-www-form-urlencoded"
    } else {
        "application/json"
    };
    let head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {ip}:{API_PORT}\r\nConnection: close\r\n\
         Accept: */*\r\nUser-Agent: {}\r\nDate: {date}\r\nAuthorization: {auth}\r\n\
         Content-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        sign::USER_AGENT,
        body.len()
    );
    s.write_all(head.as_bytes())
        .and_then(|_| s.write_all(body))
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;

    let split = find(&raw, b"\r\n\r\n").ok_or("Bad reply from the Tablo")?;
    let header = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status: u16 = header.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let mut payload = raw[split + 4..].to_vec();
    if header.contains("transfer-encoding: chunked") {
        payload = dechunk(&payload);
    }
    if status == 401 {
        return Err("The Tablo refused the request (401). Check the Cardputer's clock is right.".into());
    }
    if !(200..300).contains(&status) {
        let detail = String::from_utf8_lossy(&payload).chars().take(120).collect::<String>();
        return Err(format!("Tablo answered HTTP {status} for {path}: {detail}"));
    }
    Ok(payload)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = find(b, b"\r\n") {
        let line = String::from_utf8_lossy(&b[..eol]);
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        let start = eol + 2;
        let end = (start + size).min(b.len());
        out.extend_from_slice(&b[start..end]);
        if end + 2 > b.len() {
            break;
        }
        b = &b[end + 2..];
    }
    out
}
