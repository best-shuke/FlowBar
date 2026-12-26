use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

/// The latency test: the request the core sends through each node, and how long it waits.
pub const DELAY_URL: &str = "http://www.gstatic.com/generate_204";
const DELAY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Api {
    pub port: u16,
    pub secret: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub kind: String,
    pub current: String,
    pub choices: Vec<String>,
    pub hidden: bool,
}

impl Group {
    pub fn selectable(&self) -> bool {
        self.kind.eq_ignore_ascii_case("selector")
    }
}

// Deserialize only what the menu needs. In large profiles the omitted connection
// histories and provider metadata make up most of the response.
#[derive(Deserialize)]
struct Proxies {
    proxies: BTreeMap<String, Proxy>,
}

#[derive(Deserialize)]
struct Proxy {
    all: Option<Vec<String>>,
    now: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    hidden: bool,
}

impl Proxies {
    fn groups(mut self, order: &[String]) -> Vec<Group> {
        fn group(name: String, item: Proxy) -> Option<Group> {
            Some(Group {
                name,
                kind: item.kind,
                current: item.now.unwrap_or_default(),
                choices: item.all?,
                hidden: item.hidden,
            })
        }
        let mut groups = Vec::new();
        for name in order {
            if let Some(item) = self
                .proxies
                .remove(name)
                .and_then(|item| group(name.clone(), item))
            {
                groups.push(item);
            }
        }
        let global = self.proxies.remove("GLOBAL");
        groups.extend(
            self.proxies
                .into_iter()
                .filter_map(|(name, item)| group(name, item)),
        );
        groups.extend(global.and_then(|item| group("GLOBAL".into(), item)));
        groups
    }
}

impl Api {
    pub fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let (status, bytes) = self.exchange(method, path, body, Duration::from_secs(2))?;
        ensure!(
            (200..300).contains(&status),
            "内核控制接口返回 HTTP {status}"
        );
        if bytes.is_empty() {
            Ok(Value::Null)
        } else {
            Ok(serde_json::from_slice(&bytes)?)
        }
    }
    /// Sends one request and returns the status and body; `timeout` bounds the whole response read.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        ensure!(
            path.starts_with('/')
                && !path.contains(['\r', '\n'])
                && !self.secret.contains(['\r', '\n']),
            "控制请求参数无效"
        );
        let address = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut connection = TcpStream::connect_timeout(&address, Duration::from_millis(800))
            .context("无法连接内核")?;
        connection.set_write_timeout(Some(Duration::from_secs(2)))?;
        let bytes = body
            .map(|b| serde_json::to_vec(&b))
            .transpose()?
            .unwrap_or_default();
        write!(
            connection,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            self.port,
            self.secret,
            bytes.len()
        )?;
        connection.write_all(&bytes)?;
        let mut response = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut buf = [0; 16384];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            ensure!(!left.is_zero(), "等待内核响应超时");
            connection.set_read_timeout(Some(left.max(Duration::from_millis(1))))?;
            let count = connection.read(&mut buf)?;
            if count == 0 {
                break;
            }
            ensure!(
                response.len() + count <= 8 * 1024 * 1024,
                "控制接口响应过大"
            );
            response.extend_from_slice(&buf[..count]);
        }
        decode_response(&response)
    }
    /// Each member's latency in milliseconds, measured by the core through that member; it
    /// tests a group's members concurrently. Members that failed or ran out of time are missing.
    pub fn group_delay(&self, group: &str, url: &str) -> Result<BTreeMap<String, u16>> {
        let path = format!(
            "/group/{}/delay?url={}&timeout={}",
            encode_segment(group),
            encode_segment(url),
            DELAY_TIMEOUT.as_millis()
        );
        // The core answers once every member is done or the timeout has passed.
        let (status, bytes) =
            self.exchange("GET", &path, None, DELAY_TIMEOUT + Duration::from_secs(3))?;
        match status {
            200..300 => serde_json::from_slice(&bytes).context("延迟测试结果无效"),
            // No member passed.
            504 => Ok(BTreeMap::new()),
            _ => bail!("内核控制接口返回 HTTP {status}"),
        }
    }
    pub fn select(&self, group: &str, choice: &str) -> Result<()> {
        self.request(
            "PUT",
            &format!("/proxies/{}", encode_segment(group)),
            Some(json!({"name":choice})),
        )?;
        Ok(())
    }
    pub fn groups(&self, order: &[String]) -> Result<Vec<Group>> {
        let (status, bytes) = self.exchange("GET", "/proxies", None, Duration::from_secs(2))?;
        ensure!(status == 200, "读取策略组失败，控制接口返回 HTTP {status}");
        Ok(serde_json::from_slice::<Proxies>(&bytes)
            .context("策略组响应无效")?
            .groups(order))
    }
}
pub fn encode_segment(input: &str) -> String {
    let mut result = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            result.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(result, "%{byte:02X}").unwrap();
        }
    }
    result
}
fn decode_response(response: &[u8]) -> Result<(u16, Vec<u8>)> {
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("HTTP 响应头无效")?;
    let header = std::str::from_utf8(&response[..split])?;
    let status = header
        .lines()
        .next()
        .and_then(|s| s.split_whitespace().nth(1))
        .context("HTTP 状态缺失")?
        .parse()?;
    let body = &response[split + 4..];
    if !header.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.eq_ignore_ascii_case("transfer-encoding") && v.trim().eq_ignore_ascii_case("chunked")
        })
    }) {
        for (key, value) in header.lines().filter_map(|line| line.split_once(':')) {
            if key.eq_ignore_ascii_case("content-length") {
                ensure!(
                    value.trim().parse::<usize>()? == body.len(),
                    "HTTP 响应长度不符"
                );
            }
        }
        return Ok((status, body.to_vec()));
    }
    let mut remaining = body;
    let mut decoded = Vec::new();
    loop {
        let end = remaining
            .windows(2)
            .position(|w| w == b"\r\n")
            .context("HTTP 分块响应无效")?;
        let length = usize::from_str_radix(
            std::str::from_utf8(&remaining[..end])?
                .split(';')
                .next()
                .unwrap()
                .trim(),
            16,
        )?;
        remaining = &remaining[end + 2..];
        if length == 0 {
            ensure!(
                remaining == b"\r\n" || remaining.ends_with(b"\r\n\r\n"),
                "HTTP 分块响应被截断"
            );
            break;
        }
        if length > remaining.len().saturating_sub(2) {
            bail!("HTTP 分块响应被截断");
        }
        decoded.extend_from_slice(&remaining[..length]);
        ensure!(
            &remaining[length..length + 2] == b"\r\n",
            "HTTP 分块结束符无效"
        );
        remaining = &remaining[length + 2..];
    }
    Ok((status, decoded))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_keep_profile_order_and_include_only_real_groups_once() {
        let response = json!({"proxies": {
            "DIRECT": {"type": "Direct", "history": [{"delay": 1}]},
            "GLOBAL": {"type": "Selector", "all": ["DIRECT"], "now": "DIRECT"},
            "auto": {"type": "URLTest", "all": ["DIRECT"], "hidden": true},
            "extra": {"type": "Fallback", "all": []},
            "1": {"type": "Selector", "all": ["auto", "DIRECT"], "now": "auto"}
        }});
        let groups = serde_json::from_value::<Proxies>(response)
            .unwrap()
            .groups(&["1".into(), "missing".into(), "1".into(), "auto".into()]);
        assert_eq!(
            groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["1", "auto", "extra", "GLOBAL"]
        );
        assert!(groups[1].hidden && !groups[1].selectable());
        assert!(groups[0].selectable());
        assert_eq!(groups[0].current, "auto");
        assert_eq!(groups[0].choices, ["auto", "DIRECT"]);
    }

    #[test]
    fn chunks_and_unicode_paths() {
        let (status, bytes) = decode_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"x\r\n4\r\n\":1}\r\n0\r\n\r\n").unwrap();
        assert_eq!(status, 200);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({"x":1})
        );
        assert_eq!(encode_segment("a/b 空格"), "a%2Fb%20%E7%A9%BA%E6%A0%BC");
        assert!(
            decode_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nff\r\nx")
                .is_err()
        );
    }
    #[test]
    fn rejects_incomplete_responses_even_if_json_looks_valid() {
        assert!(decode_response(b"HTTP/1.1 200 OK\r\ncontent-Length: 3\r\n\r\n{}").is_err());
        assert!(
            decode_response(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n"
            )
            .is_err()
        );
        assert!(decode_response(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n").is_ok());
    }
    #[test]
    fn slow_trickle_cannot_keep_a_request_alive() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Api {
            port: listener.local_addr().unwrap().port(),
            secret: "test".into(),
        };
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = socket.read(&mut request);
            for byte in b"HTTP/1.1 200 OK\r\n\r\n{}" {
                if socket.write_all(&[*byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        assert!(
            api.exchange("GET", "/", None, Duration::from_millis(100))
                .is_err()
        );
        server.join().unwrap();
    }
    #[test]
    fn group_delay_reads_results_and_counts_a_timeout_as_none_passing() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Api {
            port: listener.local_addr().unwrap().port(),
            secret: "secret".into(),
        };
        let server = std::thread::spawn(move || {
            let mut requests = vec![];
            for response in [
                "200 OK\r\n\r\n{\"香港 01\":120,\"DIRECT\":8}",
                "504 Gateway Timeout\r\n\r\n{\"message\":\"Timeout\"}",
                "404 Not Found\r\n\r\n{\"message\":\"resource not found\"}",
            ] {
                let (mut connection, _) = listener.accept().unwrap();
                let mut request = vec![];
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let read = connection.read(&mut buffer).unwrap();
                    request.extend_from_slice(&buffer[..read]);
                }
                requests.push(String::from_utf8(request).unwrap());
                write!(connection, "HTTP/1.1 {response}").unwrap();
            }
            requests
        });
        let delays = api.group_delay("节点 / 选择", DELAY_URL).unwrap();
        assert_eq!(delays["香港 01"], 120);
        assert_eq!(delays["DIRECT"], 8);
        assert!(
            api.group_delay("节点 / 选择", DELAY_URL)
                .unwrap()
                .is_empty()
        );
        assert!(api.group_delay("节点 / 选择", DELAY_URL).is_err());
        let requests = server.join().unwrap();
        assert!(requests[0].starts_with(
            "GET /group/%E8%8A%82%E7%82%B9%20%2F%20%E9%80%89%E6%8B%A9/delay?url=http%3A%2F%2Fwww.gstatic.com%2Fgenerate_204&timeout=5000 HTTP/1.1\r\n"
        ));
    }
}
