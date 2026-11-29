//! Request signing for the Tablo's local API on port 8887 (4th Gen, and
//! legacy units after the 2.2.58 transition).
//!
//! Authorization: tablo:<DEVICE_KEY>:<hex HMAC-MD5(HASH_KEY,
//!                  METHOD\nPATH\nmd5hex(body) or ""\nDATE)>
//! The keys are the static ones in Tablo's own app, as used by tablo2plex
//! and ha-tablo. No account login is involved.

use std::time::{SystemTime, UNIX_EPOCH};

const HASH_KEY: &[u8] = b"6l8jU5N43cEilqItmT3U2M2PFM3qPziilXqau9ys";
const DEVICE_KEY: &str = "ljpg6ZkwShVv8aI12E2LP55Ep8vq1uYDPvX0DdTB";
pub const USER_AGENT: &str = "Tablo-FAST/1.7.0 (Mobile; iPhone; iOS 18.4)";

/// (Authorization, Date) header values for one request. `path` has no query.
pub fn headers(method: &str, path: &str, body: &[u8]) -> (String, String) {
    let date = http_date(SystemTime::now());
    (authorization(method, path, body, &date), date)
}

pub fn authorization(method: &str, path: &str, body: &[u8], date: &str) -> String {
    let body_hash = if body.is_empty() { String::new() } else { hex(&md5(body)) };
    let msg = format!("{method}\n{path}\n{body_hash}\n{date}");
    format!("tablo:{DEVICE_KEY}:{}", hex(&hmac_md5(HASH_KEY, msg.as_bytes())))
}

/// RFC 1123 date in GMT, e.g. "Sun, 29 Nov 2026 01:30:00 GMT".
pub fn http_date(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    const WD: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"]; // 1970-01-01 was a Thursday
    const MO: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        WD[days.rem_euclid(7) as usize],
        d,
        MO[(m - 1) as usize],
        y,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hmac_md5(key: &[u8], msg: &[u8]) -> [u8; 16] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..16].copy_from_slice(&md5(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(msg);
    let mut outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&md5(&inner));
    md5(&outer)
}

/// MD5 (RFC 1321). Only used for this request signature.
pub fn md5(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);

    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.chunks_exact(64) {
        let m: Vec<u32> =
            chunk.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn md5_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"The quick brown fox jumps over the lazy dog")), "9e107d9d372bb6826bd81d3542a419d6");
        let long = vec![b'a'; 1000];
        assert_eq!(hex(&md5(&long)), "cabe45dcc9ae5b66ba86600cca6b8ba8");
    }

    #[test]
    fn date_format() {
        let t = UNIX_EPOCH + Duration::from_secs(1_795_915_800); // 2026-11-29 01:30:00 UTC
        assert_eq!(http_date(t), "Sun, 29 Nov 2026 01:30:00 GMT");
        assert_eq!(http_date(UNIX_EPOCH), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[test]
    fn signature_matches_python_reference() {
        let d = "Sun, 29 Nov 2026 01:30:00 GMT";
        assert_eq!(
            authorization("GET", "/server/info", b"", d),
            "tablo:ljpg6ZkwShVv8aI12E2LP55Ep8vq1uYDPvX0DdTB:e800ffcaea63db6cc526deec685faec7"
        );
        assert_eq!(
            authorization("POST", "/guide/channels/132/watch", b"{\"x\": 1}", d),
            "tablo:ljpg6ZkwShVv8aI12E2LP55Ep8vq1uYDPvX0DdTB:d2132f4567d82997098dd63f13a269c6"
        );
    }
}
