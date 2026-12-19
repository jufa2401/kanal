//! HTTPS (rustls, no OpenSSL from the TV: its libcrypto is 1.0.2)

use std::io::Read;
use std::time::Duration;

#[derive(Clone)]
pub struct Net {
    pub(crate) agent: ureq::Agent,
}

impl Net {
    pub fn new() -> Net {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(30)))
            .user_agent(crate::USER_AGENT)
            // Channel hosts stay connected between zaps (one Akamai host per channel)
            .max_idle_age(Duration::from_secs(300))
            .max_idle_connections_per_host(2)
            .build();
        Net { agent: config.into() }
    }

    /// A whole small reply (playlists, JSON) as text
    pub fn text(&self, url: &str) -> Result<String, String> {
        let mut res = self.agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
        res.body_mut()
            .with_config()
            .limit(8 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| format!("{url}: {e}"))
    }

    /// A reply as a stream (segments: demuxed while they arrive)
    pub fn reader(&self, url: &str) -> Result<impl Read + use<>, String> {
        let res = self.agent.get(url).call().map_err(|e| format!("{url}: {e}"))?;
        Ok(res.into_body().into_reader())
    }

    /// A small binary reply (an I-frame, an init section, a key), optionally a byte range (first..=last) of it;
    /// at most `limit` bytes. A server that ignores the range sends the whole file: the piece is cut out.
    pub fn bytes(&self, url: &str, range: Option<(u64, u64)>, limit: u64) -> Result<Vec<u8>, String> {
        let mut req = self.agent.get(url).header("Accept-Encoding", "identity");
        if let Some((first, last)) = range {
            req = req.header("Range", &format!("bytes={first}-{last}"));
        }
        let res = req.call().map_err(|e| format!("{url}: {e}"))?;
        let whole = range.is_some() && res.status().as_u16() == 200;
        // (A whole file is read only up to the piece's end, and never past the limit)
        let cap = if whole { range.map_or(limit, |(_, last)| last.saturating_add(1).min(limit)) } else { limit };
        let mut body = Vec::new();
        res.into_body().into_reader().take(cap).read_to_end(&mut body).map_err(|e| format!("{url}: {e}"))?;
        match range {
            Some((first, last)) if whole => usize::try_from(first)
                .ok()
                .zip(usize::try_from(last).ok())
                .filter(|&(f, l)| f <= l && l < body.len())
                .map(|(f, l)| body[f..=l].to_vec())
                .ok_or_else(|| format!("{url}: range {first}-{last} not served")),
            _ => Ok(body),
        }
    }
}

impl Default for Net {
    fn default() -> Self {
        Self::new()
    }
}
