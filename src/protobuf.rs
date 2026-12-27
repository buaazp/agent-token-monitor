use crate::model::{ParsedFile, SessionMeta, UsageRecord};
use crate::pricing::{enum_to_name, normalize_model_name};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum ProtoVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

pub fn parse_varint(data: &[u8], mut i: usize) -> (u64, usize) {
    let mut val: u64 = 0;
    let mut shift: u32 = 0;
    let n = data.len();
    while i < n {
        let b = data[i];
        i += 1;
        if shift < 64 {
            val |= ((b & 0x7F) as u64) << shift;
        }
        if (b & 0x80) == 0 {
            break;
        }
        shift += 7;
    }
    (val, i)
}

pub fn parse_proto_dict<'a>(data: &'a [u8]) -> HashMap<u64, Vec<ProtoVal<'a>>> {
    let mut i = 0;
    let n = data.len();
    let mut res: HashMap<u64, Vec<ProtoVal<'a>>> = HashMap::new();
    while i < n {
        let (tag, next_i) = parse_varint(data, i);
        i = next_i;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        if fn_num == 0 {
            break;
        }
        match wt {
            0 => {
                let (val, ni) = parse_varint(data, i);
                i = ni;
                res.entry(fn_num).or_default().push(ProtoVal::Varint(val));
            }
            1 => {
                if i + 8 > n {
                    break;
                }
                res.entry(fn_num)
                    .or_default()
                    .push(ProtoVal::Bytes(&data[i..i + 8]));
                i += 8;
            }
            2 => {
                let (ln, ni) = parse_varint(data, i);
                i = ni;
                let len = ln as usize;
                if i + len > n {
                    break;
                }
                res.entry(fn_num)
                    .or_default()
                    .push(ProtoVal::Bytes(&data[i..i + len]));
                i += len;
            }
            5 => {
                if i + 4 > n {
                    break;
                }
                res.entry(fn_num)
                    .or_default()
                    .push(ProtoVal::Bytes(&data[i..i + 4]));
                i += 4;
            }
            _ => break,
        }
    }
    res
}

fn first_varint(map: &HashMap<u64, Vec<ProtoVal<'_>>>, key: u64) -> u64 {
    match map.get(&key).and_then(|v| v.first()) {
        Some(ProtoVal::Varint(x)) => *x,
        _ => 0,
    }
}

fn first_bytes<'a>(map: &HashMap<u64, Vec<ProtoVal<'a>>>, key: u64) -> Option<&'a [u8]> {
    match map.get(&key).and_then(|v| v.first()) {
        Some(ProtoVal::Bytes(b)) => Some(*b),
        _ => None,
    }
}

fn first_str(map: &HashMap<u64, Vec<ProtoVal<'_>>>, key: u64) -> String {
    first_bytes(map, key)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default()
}

pub fn extract_max_step_idx(values: Option<&Vec<ProtoVal<'_>>>) -> Option<i64> {
    let vals = values?;
    let mut max_idx: Option<i64> = None;
    for item in vals {
        match item {
            ProtoVal::Varint(v) => {
                let iv = *v as i64;
                max_idx = Some(max_idx.map_or(iv, |m| m.max(iv)));
            }
            ProtoVal::Bytes(bytes) => {
                let mut i = 0;
                let n = bytes.len();
                while i < n {
                    let (v, ni) = parse_varint(bytes, i);
                    i = ni;
                    let iv = v as i64;
                    max_idx = Some(max_idx.map_or(iv, |m| m.max(iv)));
                }
            }
        }
    }
    max_idx
}

fn resolve_turn_idx(user_step_idxs: &[i64], step_idx: Option<i64>) -> Option<i64> {
    let si = step_idx?;
    if user_step_idxs.is_empty() || si < 0 {
        return None;
    }
    let pos = user_step_idxs.partition_point(|&u| u <= si);
    if pos > 0 {
        Some(pos as i64)
    } else {
        None
    }
}

fn nearest_step_ts(sorted_steps: &[(i64, i64)], target_idx: i64) -> i64 {
    if sorted_steps.is_empty() {
        return 0;
    }
    let pos = sorted_steps.partition_point(|&(idx, _)| idx <= target_idx);
    if pos > 0 {
        sorted_steps[pos - 1].1
    } else {
        sorted_steps[0].1
    }
}

pub(crate) fn sqlite_ro_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let (mut normalized, forced_win) = if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        (format!("//{rest}"), true)
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        (rest.to_string(), true)
    } else {
        (raw.into_owned(), false)
    };

    let bytes = normalized.as_bytes();
    let looks_windows_path = forced_win
        || cfg!(target_os = "windows")
        || normalized.starts_with(r"\\")
        || (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\');
    if looks_windows_path {
        normalized = normalized.replace('\\', "/");
    }

    let encoded = normalized
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");

    let eb = encoded.as_bytes();
    if encoded.starts_with("//") {
        format!("file:{encoded}?mode=ro")
    } else if eb.len() >= 3 && eb[0].is_ascii_alphabetic() && eb[1] == b':' && eb[2] == b'/' {
        format!("file:/{encoded}?mode=ro")
    } else {
        format!("file:{encoded}?mode=ro")
    }
}

fn open_ro_sqlite(path: &Path) -> rusqlite::Result<Connection> {
    let uri = sqlite_ro_uri(path);
    let flags =
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(uri, flags)?;
    let _ = conn.busy_timeout(Duration::from_millis(1500));
    Ok(conn)
}

pub fn parse_antigravity_summaries_db(path: &Path) -> HashMap<String, SessionMeta> {
    let mut meta_map = HashMap::new();
    let Ok(conn) = open_ro_sqlite(path) else {
        return meta_map;
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT conversation_id, title, parent_conversation_id, agent_name FROM conversation_summaries",
    ) else {
        return meta_map;
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let cid: String = row.get(0)?;
        let title: Option<String> = row.get(1)?;
        let pid: Option<String> = row.get(2)?;
        let aname: Option<String> = row.get(3)?;
        Ok((
            cid,
            SessionMeta {
                title: title.unwrap_or_default(),
                parent_id: pid.unwrap_or_default(),
                agent_name: aname.unwrap_or_default(),
                project: String::new(),
            },
        ))
    }) else {
        return meta_map;
    };
    for row in rows.flatten() {
        meta_map.insert(row.0, row.1);
    }
    meta_map
}

pub fn parse_antigravity_db(db_path: &Path, source: &str) -> ParsedFile {
    let mut parsed = ParsedFile::default();
    let cid = db_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if cid.is_empty() {
        return parsed;
    }

    let Ok(conn) = open_ro_sqlite(db_path) else {
        return parsed;
    };

    let mut step_map: HashMap<String, (i64, i64, Vec<u8>)> = HashMap::new();
    let mut step_idx_ts: HashMap<i64, i64> = HashMap::new();
    let mut user_step_idxs: Vec<i64> = Vec::new();
    let mut img_events: Vec<i64> = Vec::new();

    if let Ok(mut stmt) = conn.prepare("SELECT idx FROM steps WHERE step_type = 14 ORDER BY idx ASC") {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, i64>(0)) {
            for idx in rows.flatten() {
                user_step_idxs.push(idx);
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare("SELECT idx, metadata FROM steps WHERE metadata IS NOT NULL") {
        if let Ok(rows) = stmt.query_map([], |row| {
            let idx: i64 = row.get(0)?;
            let meta: Vec<u8> = row.get(1)?;
            Ok((idx, meta))
        }) {
            for row in rows.flatten() {
                let (idx, meta) = row;
                let d = parse_proto_dict(&meta);
                let ts = first_bytes(&d, 1)
                    .map(|b| {
                        let t = parse_proto_dict(b);
                        first_varint(&t, 1) as i64
                    })
                    .unwrap_or(0);
                step_idx_ts.insert(idx, ts);

                if let Some(b4) = first_bytes(&d, 4) {
                    let t4 = parse_proto_dict(b4);
                    if first_str(&t4, 2) == "generate_image" && ts > 0 {
                        img_events.push(ts);
                    }
                }
                if let Some(b9) = first_bytes(&d, 9) {
                    let u9 = parse_proto_dict(b9);
                    let bot_id = {
                        let s = first_str(&u9, 7);
                        if s.is_empty() {
                            format!("step_{idx}")
                        } else {
                            s
                        }
                    };
                    step_map.insert(bot_id, (idx, ts, b9.to_vec()));
                }
            }
        }
    }

    let mut sorted_steps: Vec<(i64, i64)> = step_idx_ts
        .iter()
        .filter(|&(_, &ts)| ts > 0)
        .map(|(&idx, &ts)| (idx, ts))
        .collect();
    sorted_steps.sort_unstable_by_key(|&(idx, _)| idx);

    let mut seen_bots: HashSet<String> = HashSet::new();
    let mut db_enum_map: HashMap<u64, String> = HashMap::new();

    if let Ok(mut stmt) = conn.prepare("SELECT idx, data FROM gen_metadata") {
        if let Ok(rows) = stmt.query_map([], |row| {
            let gidx: i64 = row.get(0)?;
            let blob: Vec<u8> = row.get(1)?;
            Ok((gidx, blob))
        }) {
            for row in rows.flatten() {
                let (gidx, blob) = row;
                let d = parse_proto_dict(&blob);
                let Some(b1) = first_bytes(&d, 1) else {
                    continue;
                };
                let m1 = parse_proto_dict(b1);
                let p3 = first_bytes(&m1_or_d(&d), 3)
                    .map(parse_proto_dict)
                    .unwrap_or_default();
                let u4 = first_bytes(&m1, 4)
                    .map(parse_proto_dict)
                    .unwrap_or_default();

                let bot_id = {
                    let s = first_str(&u4, 7);
                    if s.is_empty() {
                        format!("gen_{gidx}")
                    } else {
                        s
                    }
                };
                seen_bots.insert(bot_id.clone());

                let me = {
                    let e = first_varint(&m1, 3);
                    if e > 0 { e } else { first_varint(&u4, 1) }
                };
                let mut mid = first_str(&m1, 19);
                if mid.is_empty() {
                    mid = first_str(&p3, 28);
                }
                let mn = first_str(&m1, 21);

                let mut last_step_kv: Option<i64> = None;
                if let Some(items) = m1.get(&20) {
                    for item in items {
                        if let ProtoVal::Bytes(ib) = item {
                            let kvd = parse_proto_dict(ib);
                            if first_str(&kvd, 1) == "last_step_index" {
                                if let Ok(v) = first_str(&kvd, 2).parse::<i64>() {
                                    last_step_kv = Some(v);
                                }
                            }
                        }
                    }
                }

                let target_sidx = extract_max_step_idx(d.get(&2))
                    .or(last_step_kv)
                    .or_else(|| step_map.get(&bot_id).map(|(idx, _, _)| *idx));
                let ts = if let Some(&(_, step_ts, _)) = step_map.get(&bot_id).filter(|(_, t, _)| *t > 0) {
                    step_ts
                } else if let Some(sidx) = target_sidx {
                    step_idx_ts
                        .get(&sidx)
                        .copied()
                        .filter(|&t| t > 0)
                        .unwrap_or_else(|| nearest_step_ts(&sorted_steps, sidx))
                } else {
                    sorted_steps.last().map(|&(_, t)| t).unwrap_or(0)
                };

                let inp = first_varint(&u4, 2);
                let out = first_varint(&u4, 3);
                let cache_write = first_varint(&u4, 4);
                let cache_read = first_varint(&u4, 5);
                let think = first_varint(&u4, 9);
                let stream_sec = first_bytes(&m1, 12)
                    .map(|sb| {
                        let sm = parse_proto_dict(sb);
                        first_varint(&sm, 1) as f64 + first_varint(&sm, 2) as f64 / 1e9
                    })
                    .unwrap_or(0.0);

                let mname = normalize_model_name(&mn, me, &mid);
                if me > 0 && !mname.starts_with("Unknown") {
                    db_enum_map.insert(me, mname.clone());
                }
                if inp + cache_write + cache_read + out == 0 {
                    continue;
                }

                parsed.records.push(UsageRecord {
                    ts,
                    source: source.to_string(),
                    session_id: cid.clone(),
                    dedup_key: format!("{cid}:gen:{bot_id}"),
                    model: mname,
                    model_id: mid,
                    input_tokens: inp,
                    cache_read_tokens: cache_read,
                    cache_write_tokens: cache_write,
                    output_tokens: out,
                    thinking_tokens: think,
                    img_count: 0,
                    stream_sec,
                    turn_idx: resolve_turn_idx(&user_step_idxs, target_sidx),
                });
            }
        }
    }

    for (bot_id, (step_idx, ts, b9)) in step_map {
        if seen_bots.contains(&bot_id) {
            continue;
        }
        let u9 = parse_proto_dict(&b9);
        let me = first_varint(&u9, 1);
        let inp = first_varint(&u9, 2);
        let out = first_varint(&u9, 3);
        let cache_write = first_varint(&u9, 4);
        let cache_read = first_varint(&u9, 5);
        let think = first_varint(&u9, 9);
        if inp + cache_write + cache_read + out == 0 {
            continue;
        }
        // Prefer learned chat[21] name for this enum within the same DB over static fallback.
        let mname = db_enum_map
            .get(&me)
            .cloned()
            .or_else(|| enum_to_name(me).map(|s| s.to_string()))
            .unwrap_or_else(|| normalize_model_name("", me, ""));

        parsed.records.push(UsageRecord {
            ts,
            source: source.to_string(),
            session_id: cid.clone(),
            dedup_key: format!("{cid}:step:{bot_id}"),
            model: mname,
            model_id: String::new(),
            input_tokens: inp,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            output_tokens: out,
            thinking_tokens: think,
            img_count: 0,
            stream_sec: 0.0,
            turn_idx: resolve_turn_idx(&user_step_idxs, Some(step_idx)),
        });
    }

    for ts in img_events {
        parsed.records.push(UsageRecord {
            ts,
            source: source.to_string(),
            session_id: cid.clone(),
            dedup_key: String::new(),
            model: "generate_image".to_string(),
            model_id: "generate_image".to_string(),
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            thinking_tokens: 0,
            img_count: 1,
            stream_sec: 0.0,
            turn_idx: None,
        });
    }

    parsed
}

fn m1_or_d<'a>(d: &'a HashMap<u64, Vec<ProtoVal<'a>>>) -> &'a HashMap<u64, Vec<ProtoVal<'a>>> {
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn enc_varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                out.push(b | 0x80);
            } else {
                out.push(b);
                break;
            }
        }
        out
    }

    fn pb_varint(fn_num: u64, val: u64) -> Vec<u8> {
        let mut out = enc_varint(fn_num << 3);
        out.extend(enc_varint(val));
        out
    }

    fn pb_bytes(fn_num: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = enc_varint((fn_num << 3) | 2);
        out.extend(enc_varint(payload.len() as u64));
        out.extend(payload);
        out
    }

    #[test]
    fn parses_packed_step_idx_cache_write_and_enum_learning() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("11111111-1111-1111-1111-111111111111.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .unwrap();

        let old_ts = 1_700_000_000u64;
        let new_ts = 1_700_500_000u64;
        conn.execute(
            "INSERT INTO steps VALUES (0, 14, ?1)",
            [pb_bytes(1, &pb_varint(1, old_ts))],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO steps VALUES (5, 15, ?1)",
            [pb_bytes(1, &pb_varint(1, new_ts))],
        )
        .unwrap();

        // Step 6 has u9 only (bot_step_only) with future enum 1999
        let mut u9 = Vec::new();
        u9.extend(pb_varint(1, 1999));
        u9.extend(pb_varint(2, 300));
        u9.extend(pb_varint(3, 50));
        u9.extend(pb_varint(5, 400));
        u9.extend(pb_bytes(7, b"bot_step_only"));
        let mut s6 = pb_bytes(1, &pb_varint(1, new_ts + 10));
        s6.extend(pb_bytes(9, &u9));
        conn.execute("INSERT INTO steps VALUES (6, 15, ?1)", [s6])
            .unwrap();

        // gen_metadata row with packed d[2] = [3, 5], cache_write=250, unknown enum 1999 with label
        let mut u4 = Vec::new();
        u4.extend(pb_varint(1, 1999));
        u4.extend(pb_varint(2, 1000));
        u4.extend(pb_varint(3, 150));
        u4.extend(pb_varint(4, 250));
        u4.extend(pb_varint(5, 3000));
        u4.extend(pb_bytes(7, b"bot_packed"));
        let mut stream_dur = Vec::new();
        stream_dur.extend(pb_varint(1, 2));
        stream_dur.extend(pb_varint(2, 500_000_000));
        let mut m1 = Vec::new();
        m1.extend(pb_varint(3, 1999));
        m1.extend(pb_bytes(4, &u4));
        m1.extend(pb_bytes(12, &stream_dur));
        m1.extend(pb_bytes(21, b"Gemini 5 Future (High)"));
        let mut packed = enc_varint(3);
        packed.extend(enc_varint(5));
        let mut gen = pb_bytes(1, &m1);
        gen.extend(pb_bytes(2, &packed));
        conn.execute("INSERT INTO gen_metadata VALUES (0, ?1)", [gen])
            .unwrap();
        drop(conn);

        let parsed = parse_antigravity_db(&db_path, "antigravity-cli");
        assert_eq!(parsed.records.len(), 2);
        let gen_rec = parsed
            .records
            .iter()
            .find(|r| r.dedup_key.contains("bot_packed"))
            .unwrap();
        assert_eq!(gen_rec.ts, new_ts as i64);
        assert_eq!(gen_rec.input_tokens, 1000);
        assert_eq!(gen_rec.cache_write_tokens, 250);
        assert_eq!(gen_rec.cache_read_tokens, 3000);
        assert_eq!(gen_rec.output_tokens, 150);
        assert_eq!(gen_rec.model, "Gemini 5 Future (High)");
        assert!((gen_rec.stream_sec - 2.5).abs() < 1e-6);

        let step_rec = parsed
            .records
            .iter()
            .find(|r| r.dedup_key.contains("bot_step_only"))
            .unwrap();
        assert_eq!(step_rec.model, "Gemini 5 Future (High)");
        assert_eq!(gen_rec.turn_idx, Some(1));
        assert_eq!(step_rec.turn_idx, Some(1));
    }

    #[test]
    fn preserves_helium_orchestrator_label_on_enum_1669_for_gen_and_orphan_step() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("22222222-2222-2222-2222-222222222222.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .unwrap();

        let ts = 1_700_600_000u64;
        conn.execute(
            "INSERT INTO steps VALUES (0, 14, ?1)",
            [pb_bytes(1, &pb_varint(1, ts))],
        )
        .unwrap();

        let mut u9 = Vec::new();
        u9.extend(pb_varint(1, 1669));
        u9.extend(pb_varint(2, 200));
        u9.extend(pb_varint(3, 40));
        u9.extend(pb_bytes(7, b"bot_orphan_1669"));
        let mut s2 = pb_bytes(1, &pb_varint(1, ts + 5));
        s2.extend(pb_bytes(9, &u9));
        conn.execute("INSERT INTO steps VALUES (2, 15, ?1)", [s2])
            .unwrap();

        let mut u4 = Vec::new();
        u4.extend(pb_varint(1, 1669));
        u4.extend(pb_varint(2, 500));
        u4.extend(pb_varint(3, 100));
        u4.extend(pb_bytes(7, b"bot_gen_1669"));
        let mut m1 = Vec::new();
        m1.extend(pb_varint(3, 1669));
        m1.extend(pb_bytes(4, &u4));
        m1.extend(pb_bytes(19, b"gemini-flash-worker-agy"));
        m1.extend(pb_bytes(21, b"Gemini Helium (Orchestrator)"));
        let mut gen = pb_bytes(1, &m1);
        gen.extend(pb_varint(2, 1));
        conn.execute("INSERT INTO gen_metadata VALUES (0, ?1)", [gen])
            .unwrap();
        drop(conn);

        let parsed = parse_antigravity_db(&db_path, "antigravity-cli");
        assert_eq!(parsed.records.len(), 2);
        for rec in &parsed.records {
            assert_eq!(rec.model, "Gemini Helium (Orchestrator)");
            assert_eq!(rec.turn_idx, Some(1));
        }
    }

    #[test]
    fn sqlite_ro_uri_handles_unix_windows_verbatim_and_unc() {
        assert_eq!(
            sqlite_ro_uri(Path::new("/tmp/a#b?c%20.db")),
            "file:/tmp/a%23b%3Fc%2520.db?mode=ro"
        );
        assert_eq!(
            sqlite_ro_uri(Path::new(r"C:\Users\name\a#b?c%20.db")),
            "file:/C:/Users/name/a%23b%3Fc%2520.db?mode=ro"
        );
        assert_eq!(
            sqlite_ro_uri(Path::new(r"\\?\D:\Data\test.db")),
            "file:/D:/Data/test.db?mode=ro"
        );
        assert_eq!(
            sqlite_ro_uri(Path::new(r"\\?\UNC\nas\share\conv.db")),
            "file://nas/share/conv.db?mode=ro"
        );
    }
}
