//! Xray's cumulative per-outbound traffic counters.
use serde_json::{json, Value};

pub fn parse_stats(data: &[u8]) -> Result<Value, String> {
    let value: Value = serde_json::from_slice(data)
        .map_err(|_| "Некорректный ответ статистики Xray".to_owned())?;
    let mut totals = [[0u64; 2]; 2];
    for item in value["stat"].as_array().into_iter().flatten() {
        let Some(name) = item["name"].as_str() else {
            continue;
        };
        let row_col = match name {
            "outbound>>>direct>>>traffic>>>uplink" => (0, 0),
            "outbound>>>direct>>>traffic>>>downlink" => (0, 1),
            "outbound>>>vpn-out>>>traffic>>>uplink" => (1, 0),
            "outbound>>>vpn-out>>>traffic>>>downlink" => (1, 1),
            _ => continue,
        };
        totals[row_col.0][row_col.1] += item["value"].as_u64().unwrap_or(0);
    }
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(json!({"direct":{"up":totals[0][0],"down":totals[0][1]},
        "vpn":{"up":totals[1][0],"down":totals[1][1]},"ts_ms":ts_ms}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_xray_outbound_counters() {
        let stats = parse_stats(br#"{"stat":[{"name":"outbound>>>vpn-out>>>traffic>>>uplink","value":15},{"name":"outbound>>>vpn-out>>>traffic>>>downlink","value":70},{"name":"outbound>>>direct>>>traffic>>>downlink","value":900},{"name":"outbound>>>vpn-relay>>>traffic>>>downlink","value":99}]}"#).unwrap();
        assert_eq!(stats["vpn"], json!({"up":15,"down":70}));
        assert_eq!(stats["direct"], json!({"up":0,"down":900}));
        assert!(stats["ts_ms"].as_u64().unwrap() > 0);
        assert!(parse_stats(b"invalid").is_err());
    }
}
