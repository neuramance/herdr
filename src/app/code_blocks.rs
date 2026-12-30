use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const MAX_CACHED_TRANSCRIPTS: usize = 32;
const MAX_BLOCKS_PER_PANE: usize = 24;
const MAX_BLOCK_BYTES: usize = 32 * 1024;
const MAX_COLD_TAIL_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 512 * 1024;
const MAX_SESSION_ID_LEN: usize = 256;
const MAX_CODEX_DAY_DIRS: usize = 60;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TranscriptLookupKey {
    agent: String,
    session_id: String,
}

#[derive(Clone, Debug)]
struct CachedTranscriptBlocks {
    len: u64,
    modified: Option<SystemTime>,
    blocks: Vec<String>,
}

#[derive(Default)]
pub(crate) struct CodeBlockTranscriptCache {
    resolved_paths: HashMap<TranscriptLookupKey, PathBuf>,
    entries: HashMap<PathBuf, CachedTranscriptBlocks>,
}

impl CodeBlockTranscriptCache {
    pub(crate) fn blocks_for_session(
        &mut self,
        agent: &str,
        session_id: &str,
        cwd: Option<&Path>,
    ) -> Vec<String> {
        let Some(home) = home_dir() else {
            return Vec::new();
        };
        self.blocks_for_session_in_home(&home, agent, session_id, cwd)
    }

    pub(crate) fn blocks_for_session_in_home(
        &mut self,
        home: &Path,
        agent: &str,
        session_id: &str,
        cwd: Option<&Path>,
    ) -> Vec<String> {
        if !valid_session_id(session_id) {
            return Vec::new();
        }
        let key = TranscriptLookupKey {
            agent: agent.to_owned(),
            session_id: session_id.to_owned(),
        };
        let path = match self.resolved_paths.get(&key) {
            Some(cached) if cached.is_file() && !should_upgrade_compact_agy(agent, cached) => {
                cached.clone()
            }
            _ => {
                let Some(found) = resolve_transcript_path(home, agent, session_id, cwd) else {
                    return Vec::new();
                };
                if self.resolved_paths.len() >= MAX_CACHED_TRANSCRIPTS {
                    self.resolved_paths.clear();
                }
                self.resolved_paths.insert(key, found.clone());
                found
            }
        };
        self.read_blocks_incremental(&path, agent)
    }

    fn read_blocks_incremental(&mut self, path: &Path, agent: &str) -> Vec<String> {
        let Ok(meta) = std::fs::metadata(path) else {
            self.entries.remove(path);
            return Vec::new();
        };
        let len = meta.len();
        let modified = meta.modified().ok();
        if let Some(entry) = self.entries.get(path) {
            if entry.len == len && entry.modified == modified {
                return entry.blocks.clone();
            }
        }

        let (start_offset, mut blocks) = match self.entries.get(path) {
            Some(entry) if len >= entry.len => (entry.len, entry.blocks.clone()),
            _ => (len.saturating_sub(MAX_COLD_TAIL_BYTES), Vec::new()),
        };

        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        if start_offset > 0 && file.seek(SeekFrom::Start(start_offset)).is_err() {
            return Vec::new();
        }
        let mut reader = BufReader::new(file);
        let mut buf = Vec::new();
        if start_offset > 0 && self.entries.get(path).is_none_or(|e| e.len != start_offset) {
            let _ = reader.read_until(b'\n', &mut buf);
            buf.clear();
        }

        let mut consumed_end = reader.stream_position().unwrap_or(start_offset);
        loop {
            buf.clear();
            let read_res = reader
                .by_ref()
                .take(MAX_LINE_BYTES as u64 + 1)
                .read_until(b'\n', &mut buf);
            let Ok(n) = read_res else {
                break;
            };
            if n == 0 {
                break;
            }
            if buf.len() > MAX_LINE_BYTES && !buf.ends_with(b"\n") {
                consumed_end = consumed_end.saturating_add(n as u64);
                let mut discard = Vec::new();
                let mut finished_line = false;
                loop {
                    discard.clear();
                    let Ok(extra) = reader
                        .by_ref()
                        .take(MAX_LINE_BYTES as u64)
                        .read_until(b'\n', &mut discard)
                    else {
                        break;
                    };
                    if extra == 0 {
                        break;
                    }
                    consumed_end = consumed_end.saturating_add(extra as u64);
                    if discard.ends_with(b"\n") {
                        finished_line = true;
                        break;
                    }
                }
                if !finished_line {
                    break;
                }
                continue;
            }
            if !buf.ends_with(b"\n") {
                break;
            }
            consumed_end = consumed_end.saturating_add(n as u64);
            if buf.len() > MAX_LINE_BYTES {
                continue;
            }
            if !buf.windows(3).any(|w| w == b"```" || w == b"~~~") {
                continue;
            }
            if let Ok(line_str) = std::str::from_utf8(&buf) {
                for markdown in extract_assistant_markdown(agent, line_str) {
                    for block in extract_fenced_code_blocks(&markdown) {
                        if block.len() <= MAX_BLOCK_BYTES
                            && blocks.last().map(String::as_str) != Some(block.as_str())
                        {
                            blocks.push(block);
                        }
                    }
                }
            }
        }

        if blocks.len() > MAX_BLOCKS_PER_PANE {
            let drain = blocks.len() - MAX_BLOCKS_PER_PANE;
            blocks.drain(0..drain);
        }

        if self.entries.len() >= MAX_CACHED_TRANSCRIPTS && !self.entries.contains_key(path) {
            self.entries.clear();
        }
        self.entries.insert(
            path.to_path_buf(),
            CachedTranscriptBlocks {
                len: consumed_end,
                modified,
                blocks: blocks.clone(),
            },
        );
        blocks
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_LEN
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains("..")
        && !id.contains('\0')
        && id.bytes().all(|b| b >= 0x20 && b != 0x7f)
}

fn resolve_transcript_path(
    home: &Path,
    agent: &str,
    session_id: &str,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    match agent {
        "agy" | "antigravity" | "antigravity_cli" => {
            let logs = home
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain")
                .join(session_id)
                .join(".system_generated")
                .join("logs");
            let full = logs.join("transcript_full.jsonl");
            if full.is_file() {
                return Some(full);
            }
            let compact = logs.join("transcript.jsonl");
            compact.is_file().then_some(compact)
        }
        "claude" => {
            let projects = home.join(".claude").join("projects");
            let filename = format!("{session_id}.jsonl");
            if let Some(cwd) = cwd {
                let slug = encode_claude_project_slug(cwd);
                let direct = projects.join(slug).join(&filename);
                if direct.is_file() {
                    return Some(direct);
                }
            }
            let entries = std::fs::read_dir(&projects).ok()?;
            for entry in entries.flatten() {
                let candidate = entry.path().join(&filename);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        }
        "codex" => {
            let sessions = home.join(".codex").join("sessions");
            find_codex_session_file(&sessions, session_id)
        }
        _ => None,
    }
}

fn encode_claude_project_slug(cwd: &Path) -> String {
    cwd.to_string_lossy()
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | '.' | ':' => '-',
            other => other,
        })
        .collect()
}

fn should_upgrade_compact_agy(agent: &str, cached: &Path) -> bool {
    matches!(agent, "agy" | "antigravity" | "antigravity_cli")
        && cached.file_name().and_then(|n| n.to_str()) == Some("transcript.jsonl")
        && cached
            .parent()
            .is_some_and(|dir| dir.join("transcript_full.jsonl").is_file())
}

fn find_codex_session_file(sessions_root: &Path, session_id: &str) -> Option<PathBuf> {
    let suffix = format!("-{session_id}.jsonl");
    let exact = format!("{session_id}.jsonl");
    let mut visited_days = 0usize;
    let mut years = sorted_subdirs_desc(sessions_root);
    for year in years.drain(..) {
        for month in sorted_subdirs_desc(&year) {
            for day in sorted_subdirs_desc(&month) {
                visited_days += 1;
                if visited_days > MAX_CODEX_DAY_DIRS {
                    return None;
                }
                let Ok(files) = std::fs::read_dir(&day) else {
                    continue;
                };
                for entry in files.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.ends_with(&suffix) || name == exact {
                        let path = entry.path();
                        if path.is_file() {
                            return Some(path);
                        }
                    }
                }
            }
        }
    }
    None
}

fn sorted_subdirs_desc(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    paths.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    paths
}

fn extract_assistant_markdown(agent: &str, json_line: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json_line) else {
        return Vec::new();
    };
    let mut texts = Vec::new();
    match agent {
        "agy" | "antigravity" | "antigravity_cli" => {
            if value.get("source").and_then(serde_json::Value::as_str) == Some("MODEL")
                && value.get("type").and_then(serde_json::Value::as_str) == Some("PLANNER_RESPONSE")
            {
                if let Some(content) = value.get("content").and_then(serde_json::Value::as_str) {
                    texts.push(content.to_owned());
                }
            }
        }
        "claude" => {
            if value.get("type").and_then(serde_json::Value::as_str) == Some("assistant") {
                if let Some(blocks) = value
                    .get("message")
                    .and_then(|msg| msg.get("content"))
                    .and_then(serde_json::Value::as_array)
                {
                    for block in blocks {
                        if block.get("type").and_then(serde_json::Value::as_str) == Some("text") {
                            if let Some(text) =
                                block.get("text").and_then(serde_json::Value::as_str)
                            {
                                texts.push(text.to_owned());
                            }
                        }
                    }
                }
            }
        }
        "codex" => {
            let entry_type = value.get("type").and_then(serde_json::Value::as_str);
            let Some(payload) = value.get("payload") else {
                return texts;
            };
            if entry_type == Some("response_item")
                && payload.get("role").and_then(serde_json::Value::as_str) == Some("assistant")
            {
                if let Some(content) = payload.get("content").and_then(serde_json::Value::as_array)
                {
                    for item in content {
                        if let Some(text) = item.get("text").and_then(serde_json::Value::as_str) {
                            texts.push(text.to_owned());
                        }
                    }
                } else if let Some(text) =
                    payload.get("content").and_then(serde_json::Value::as_str)
                {
                    texts.push(text.to_owned());
                }
            } else if entry_type == Some("event_msg")
                && payload.get("type").and_then(serde_json::Value::as_str) == Some("agent_message")
            {
                if let Some(text) = payload.get("message").and_then(serde_json::Value::as_str) {
                    texts.push(text.to_owned());
                }
            }
        }
        _ => {}
    }
    texts
}

pub(crate) fn extract_fenced_code_blocks(markdown: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut open_fence: Option<(char, usize, usize)> = None;
    let mut current = String::new();

    for raw_line in markdown.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        let trimmed = &line[leading_spaces..];

        if let Some((fence_char, fence_len, fence_indent)) = open_fence {
            if leading_spaces <= 3 && is_closing_fence(trimmed, fence_char, fence_len) {
                let text = current.trim_end_matches(['\n', '\r']).to_owned();
                if !text.trim().is_empty() {
                    blocks.push(text);
                }
                current.clear();
                open_fence = None;
                continue;
            }
            if !current.is_empty() {
                current.push('\n');
            }
            let strip = line
                .bytes()
                .take(fence_indent)
                .take_while(|&b| b == b' ')
                .count();
            current.push_str(&line[strip..]);
        } else if leading_spaces <= 3 {
            if let Some((fence_char, fence_len)) = parse_opening_fence(trimmed) {
                open_fence = Some((fence_char, fence_len, leading_spaces));
                current.clear();
            }
        }
    }

    blocks
}

fn parse_opening_fence(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&ch| ch == first).count();
    if count < 3 {
        return None;
    }
    let info = &trimmed[count..];
    if first == '`' && info.contains('`') {
        return None;
    }
    Some((first, count))
}

fn is_closing_fence(trimmed: &str, fence_char: char, fence_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&ch| ch == fence_char).count();
    count >= fence_len && trimmed[count..].bytes().all(|b| b == b' ' || b == b'\t')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fenced_blocks_including_nested_fences_and_ignores_inline() {
        let md = concat!(
            "Run `inline` or:\n\n",
            "```bash\n",
            "sudo rmmod nvidia_uvm && sudo modprobe nvidia\n",
            "```\n\n",
            "````markdown\n",
            "```sh\n",
            "echo nested\n",
            "```\n",
            "````\n\n",
            "~~~toml\n",
            "panel_bg = \"#111111\"\n",
            "~~~\n"
        );
        let blocks = extract_fenced_code_blocks(md);
        assert_eq!(
            blocks,
            vec![
                "sudo rmmod nvidia_uvm && sudo modprobe nvidia",
                "```sh\necho nested\n```",
                "panel_bg = \"#111111\"",
            ]
        );
    }

    #[test]
    fn incremental_cache_reads_agy_claude_and_codex_transcripts() {
        let unique = format!(
            "herdr-code-blocks-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let root = std::env::temp_dir().join(unique);
        let home = root.as_path();

        let agy_logs = home.join(".gemini/antigravity-cli/brain/sess-agy/.system_generated/logs");
        std::fs::create_dir_all(&agy_logs).expect("agy dir");
        let agy_file = agy_logs.join("transcript_full.jsonl");
        std::fs::write(
            &agy_file,
            "{\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"content\":\"Run:\\n```bash\\nsudo apt update\\n```\"}\n",
        )
        .expect("write agy");

        let claude_dir = home.join(".claude/projects/-home-w-repo");
        std::fs::create_dir_all(&claude_dir).expect("claude dir");
        std::fs::write(
            claude_dir.join("sess-claude.jsonl"),
            "{\"type\":\"assistant\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"```sh\\nsecurity add-generic-password -U\\n```\"}]}}\n",
        )
        .expect("write claude");

        let codex_day = home.join(".codex/sessions/2026/12/30");
        std::fs::create_dir_all(&codex_day).expect("codex dir");
        std::fs::write(
            codex_day.join("rollout-2026-12-30T00-00-00-sess-codex.jsonl"),
            "{\"type\":\"response_item\",\"payload\":{\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"```bash\\nsudo systemctl restart nginx\\n```\"}]}}\n",
        )
        .expect("write codex");

        let mut cache = CodeBlockTranscriptCache::default();
        assert_eq!(
            cache.blocks_for_session_in_home(home, "agy", "sess-agy", None),
            vec!["sudo apt update"]
        );
        assert_eq!(
            cache.blocks_for_session_in_home(
                home,
                "claude",
                "sess-claude",
                Some(Path::new("/home/w/repo")),
            ),
            vec!["security add-generic-password -U"]
        );
        assert_eq!(
            cache.blocks_for_session_in_home(home, "codex", "sess-codex", None),
            vec!["sudo systemctl restart nginx"]
        );

        use std::io::Write;
        let mut handle = std::fs::OpenOptions::new()
            .append(true)
            .open(&agy_file)
            .expect("open append");
        writeln!(
            handle,
            "{{\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"content\":\"Next:\\n```bash\\nsudo apt upgrade -y\\n```\"}}"
        )
        .expect("append agy");
        drop(handle);

        assert_eq!(
            cache.blocks_for_session_in_home(home, "agy", "sess-agy", None),
            vec!["sudo apt update", "sudo apt upgrade -y"]
        );
        assert!(cache
            .blocks_for_session_in_home(home, "agy", "../escape", None)
            .is_empty());

        let upgrade_logs =
            home.join(".gemini/antigravity-cli/brain/sess-upgrade/.system_generated/logs");
        std::fs::create_dir_all(&upgrade_logs).expect("upgrade dir");
        std::fs::write(
            upgrade_logs.join("transcript.jsonl"),
            "{\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"content\":\"```bash\\necho compact\\n```\"}\n",
        )
        .expect("write compact");
        assert_eq!(
            cache.blocks_for_session_in_home(home, "agy", "sess-upgrade", None),
            vec!["echo compact"]
        );
        std::fs::write(
            upgrade_logs.join("transcript_full.jsonl"),
            "{\"source\":\"MODEL\",\"type\":\"PLANNER_RESPONSE\",\"content\":\"```bash\\necho full-untruncated\\n```\"}\n",
        )
        .expect("write full");
        assert_eq!(
            cache.blocks_for_session_in_home(home, "agy", "sess-upgrade", None),
            vec!["echo full-untruncated"]
        );

        let list_md = "1. Run:\n   ```bash\n   sudo apt update\n     && sudo apt upgrade\n   ```\n";
        assert_eq!(
            extract_fenced_code_blocks(list_md),
            vec!["sudo apt update\n  && sudo apt upgrade"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
