use std::time::Duration;

use serde_json::Value;

pub const MASTER_URLS: [&str; 4] = [
    "https://master1.ddnet.org/ddnet/15/servers.json",
    "https://master2.ddnet.org/ddnet/15/servers.json",
    "https://master3.ddnet.org/ddnet/15/servers.json",
    "https://master4.ddnet.org/ddnet/15/servers.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub addr: String,
    pub name: String,
    pub map: String,
    pub game_type: String,
    pub clients: usize,
    pub max_clients: usize,
}

impl Candidate {
    pub fn free_slots(&self) -> usize {
        self.max_clients.saturating_sub(self.clients)
    }
}

pub fn is_official(c: &Candidate) -> bool {
    c.game_type == "DDraceNetwork" && c.name.starts_with("DDNet ")
}

fn parse_server(entry: &Value) -> Option<Candidate> {
    let info = entry.get("info")?.as_object()?;
    if info.get("passworded").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let max_clients = info.get("max_clients").and_then(Value::as_u64)? as usize;
    if max_clients == 0 {
        return None;
    }
    let clients = info
        .get("clients")
        .and_then(Value::as_array)
        .map(|a| a.len())
        .unwrap_or(0);
    if clients >= max_clients {
        return None;
    }
    let addresses = entry.get("addresses")?.as_array()?;
    let addr = addresses.iter().filter_map(Value::as_str).find_map(|a| {
        a.strip_prefix("tw-0.6+udp://")
            .or_else(|| a.strip_prefix("udp://"))
            .filter(|rest| !rest.is_empty())
    })?;
    let name = info
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let map = info
        .get("map")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let game_type = info
        .get("game_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(Candidate {
        addr: addr.to_string(),
        name,
        map,
        game_type,
        clients,
        max_clients,
    })
}

pub fn parse(json: &str) -> Vec<Candidate> {
    let root: Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let servers = match root.get("servers").and_then(Value::as_array) {
        Some(list) => list,
        None => return Vec::new(),
    };
    let mut out: Vec<Candidate> = servers.iter().filter_map(parse_server).collect();
    out.sort_by(|a, b| {
        is_official(b)
            .cmp(&is_official(a))
            .then_with(|| b.free_slots().cmp(&a.free_slots()))
            .then_with(|| a.addr.cmp(&b.addr))
    });
    out.dedup_by(|a, b| a.addr == b.addr);
    out
}

pub fn pick(candidates: &[Candidate], seed: u64) -> Option<Candidate> {
    if candidates.is_empty() {
        return None;
    }
    let official: Vec<&Candidate> = candidates.iter().filter(|c| is_official(c)).collect();
    let pool: Vec<&Candidate> = if official.is_empty() {
        candidates.iter().collect()
    } else {
        official
    };
    Some(pool[(seed % pool.len() as u64) as usize].clone())
}

pub fn fetch() -> Result<Vec<Candidate>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build();
    let mut errors = Vec::new();
    for url in MASTER_URLS {
        match agent.get(url).call() {
            Ok(response) => match response.into_string() {
                Ok(body) => {
                    let candidates = parse(&body);
                    if !candidates.is_empty() {
                        return Ok(candidates);
                    }
                    errors.push(format!("{url}: empty server list"));
                }
                Err(e) => errors.push(format!("{url}: {e}")),
            },
            Err(e) => errors.push(format!("{url}: {e}")),
        }
    }
    Err(errors.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r#"{
      "servers": [
        {"addresses":["tw-0.6+udp://1.1.1.1:8303","tw-0.7+udp://1.1.1.1:8303"],"info":{"max_clients":16,"passworded":false,"game_type":"DDraceNetwork","name":"DDNet Test1","map":{"name":"MapA"},"clients":[]}},
        {"addresses":["tw-0.6+udp://2.2.2.2:8303"],"info":{"max_clients":64,"passworded":false,"game_type":"DDraceNetwork","name":"DDNet Busy","map":{"name":"MapB"},"clients":[{"name":"a"},{"name":"b"}]}},
        {"addresses":["tw-0.7+udp://3.3.3.3:8303"],"info":{"max_clients":16,"passworded":false,"game_type":"DDraceNetwork","name":"DDNet SevenOnly","map":{"name":"MapC"},"clients":[]}},
        {"addresses":["tw-0.6+udp://4.4.4.4:8303"],"info":{"max_clients":16,"passworded":true,"game_type":"DDraceNetwork","name":"DDNet Locked","map":{"name":"MapD"},"clients":[]}},
        {"addresses":["tw-0.6+udp://5.5.5.5:8303"],"info":{"max_clients":2,"passworded":false,"game_type":"DDraceNetwork","name":"DDNet Full","map":{"name":"MapE"},"clients":[{"name":"a"},{"name":"b"}]}},
        {"addresses":["tw-0.6+udp://6.6.6.6:8303"],"info":{"max_clients":32,"passworded":false,"game_type":"DM","name":"Other Server","map":{"name":"MapF"},"clients":[{"name":"a"}]}},
        {"addresses":["tw-0.6+udp://7.7.7.7:8303"],"info":{"max_clients":"oops","game_type":"DDraceNetwork","name":"DDNet Broken","clients":[]}},
        {"addresses":["tw-0.6+udp://8.8.8.8:8303"]},
        {"addresses":["tw-0.6+udp://1.1.1.1:8303"],"info":{"max_clients":16,"passworded":false,"game_type":"DDraceNetwork","name":"DDNet Test1 dup","map":{"name":"MapA"},"clients":[]}}
      ]
    }"#;

    #[test]
    fn server_filter_and_order() {
        let c = parse(FIXTURE);
        let addrs: Vec<&str> = c.iter().map(|x| x.addr.as_str()).collect();
        assert_eq!(
            addrs,
            vec![
                "2.2.2.2:8303",
                "1.1.1.1:8303",
                "6.6.6.6:8303",
            ]
        );
        assert_eq!(c[0].clients, 2);
        assert_eq!(c[0].map, "MapB");
        assert!(is_official(&c[0]));
        assert!(is_official(&c[1]));
        assert!(!is_official(&c[2]));
        assert_eq!(c[2].game_type, "DM");
    }

    #[test]
    fn prefer_official() {
        let c = parse(FIXTURE);
        let picks: Vec<String> = (0..4)
            .map(|seed| pick(&c, seed).unwrap().addr)
            .collect();
        assert_eq!(picks, vec!["2.2.2.2:8303", "1.1.1.1:8303", "2.2.2.2:8303", "1.1.1.1:8303"]);

        let non_official: Vec<Candidate> =
            c.into_iter().filter(|x| !is_official(x)).collect();
        let p = pick(&non_official, 5).unwrap();
        assert_eq!(p.addr, "6.6.6.6:8303");
        assert!(pick(&[], 0).is_none());
    }

    #[test]
    fn invalid_entries() {
        assert!(parse("not json").is_empty());
        assert!(parse("{}").is_empty());
        assert!(parse(r#"{"servers":[{"addresses":"bad"}]}"#).is_empty());
        let c = parse(
            r#"{"servers":[{"addresses":["tw-0.6+udp://9.9.9.9:8303"],"info":{"max_clients":8}}]}"#,
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].clients, 0);
        assert_eq!(c[0].name, "");
        assert!(!is_official(&c[0]));
    }
}
