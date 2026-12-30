use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyNormalizationMode {
    Exact,
    SmartDrag,
    TripleClick,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogicalLineSpan {
    pub(crate) start_row: u32,
    pub(crate) start_col: u16,
    pub(crate) end_row: u32,
    pub(crate) end_col: u16,
    pub(crate) text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GutterKind {
    None,
    Spaces,
    BoxBar(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuoteFrame {
    Single,
    Double,
    Subshell,
    Backtick,
}

#[derive(Clone, Debug, Default)]
struct ShellScanState {
    frames: Vec<QuoteFrame>,
    heredoc_active: bool,
}

impl ShellScanState {
    fn is_in_single_quote(&self) -> bool {
        self.frames.last() == Some(&QuoteFrame::Single)
    }

    fn is_in_quote(&self) -> bool {
        matches!(
            self.frames.last(),
            Some(QuoteFrame::Single | QuoteFrame::Double | QuoteFrame::Backtick)
        )
    }

    fn is_open(&self) -> bool {
        !self.frames.is_empty()
    }

    fn scan_line(&mut self, line: &str) {
        if self.heredoc_active {
            return;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut idx = 0usize;
        while idx < chars.len() {
            let ch = chars[idx];
            match self.frames.last().copied() {
                Some(QuoteFrame::Single) => {
                    if ch == '\'' {
                        self.frames.pop();
                    }
                    idx += 1;
                }
                Some(QuoteFrame::Double) => {
                    if ch == '\\' {
                        idx += 2;
                    } else if ch == '"' {
                        self.frames.pop();
                        idx += 1;
                    } else if ch == '$' && chars.get(idx + 1) == Some(&'(') {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Subshell);
                        }
                        idx += 2;
                    } else if ch == '`' {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Backtick);
                        }
                        idx += 1;
                    } else {
                        idx += 1;
                    }
                }
                Some(QuoteFrame::Backtick) => {
                    if ch == '\\' {
                        idx += 2;
                    } else if ch == '`' {
                        self.frames.pop();
                        idx += 1;
                    } else {
                        idx += 1;
                    }
                }
                Some(QuoteFrame::Subshell) | None => {
                    if ch == '\\' {
                        idx += 2;
                    } else if ch == '\'' {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Single);
                        }
                        idx += 1;
                    } else if ch == '"' {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Double);
                        }
                        idx += 1;
                    } else if ch == '`' {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Backtick);
                        }
                        idx += 1;
                    } else if ch == '$' && chars.get(idx + 1) == Some(&'(') {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Subshell);
                        }
                        idx += 2;
                    } else if ch == '(' {
                        if self.frames.len() < 16 {
                            self.frames.push(QuoteFrame::Subshell);
                        }
                        idx += 1;
                    } else if ch == ')' && self.frames.last() == Some(&QuoteFrame::Subshell) {
                        self.frames.pop();
                        idx += 1;
                    } else if ch == '#'
                        && self.frames.is_empty()
                        && (idx == 0 || chars[idx - 1].is_whitespace())
                    {
                        break;
                    } else {
                        if self.frames.is_empty()
                            && ch == '<'
                            && chars.get(idx + 1) == Some(&'<')
                            && chars.get(idx + 2) != Some(&'<')
                            && has_heredoc_delimiter(&chars[idx + 2..])
                        {
                            self.heredoc_active = true;
                        }
                        idx += 1;
                    }
                }
            }
        }
    }
}

fn has_heredoc_delimiter(rest: &[char]) -> bool {
    let mut i = 0usize;
    if rest.get(i) == Some(&'-') {
        i += 1;
    }
    while rest.get(i).is_some_and(|ch| ch.is_ascii_whitespace()) {
        i += 1;
    }
    let Some(&first) = rest.get(i) else {
        return false;
    };
    first.is_ascii_alphabetic() || matches!(first, '_' | '\'' | '"' | '\\')
}

#[derive(Clone, Debug)]
struct RowChunk<'a> {
    start_row: u32,
    end_row: u32,
    raw: &'a str,
    content: &'a str,
    content_start_col: u16,
    content_end_col: u16,
    gutter: GutterKind,
    gutter_col: u16,
    right_box_col: Option<u16>,
    list_hang_col: Option<u16>,
    soft_wrapped: bool,
    table_row: bool,
    decorative: bool,
    partial_first_line: bool,
}

impl<'a> RowChunk<'a> {
    fn is_blank(&self) -> bool {
        self.content.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JoinKind {
    None,
    Backslash { space: bool },
    Direct,
    Space,
}

fn is_box_bar(ch: char) -> bool {
    matches!(ch, '│' | '┃' | '▎' | '▏' | '║' | '┆' | '┇' | '┊' | '┋')
}

fn is_decorative_char(ch: char) -> bool {
    matches!(
        ch,
        '─' | '━'
            | '═'
            | '┄'
            | '┅'
            | '┈'
            | '┉'
            | '╭'
            | '╮'
            | '╰'
            | '╯'
            | '┌'
            | '┐'
            | '└'
            | '┘'
            | '├'
            | '┤'
            | '┬'
            | '┴'
            | '┼'
            | '╞'
            | '╡'
            | '╪'
            | '╔'
            | '╗'
            | '╚'
            | '╝'
            | '╠'
            | '╣'
            | '╦'
            | '╩'
            | '╬'
            | ' '
    )
}

fn is_decorative_line(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return false;
    }
    let non_space: Vec<char> = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
    if non_space.len() < 3 {
        return false;
    }
    if non_space.iter().all(|&ch| is_decorative_char(ch)) {
        return true;
    }
    non_space.len() >= 4
        && (non_space.iter().all(|&ch| ch == '-') || non_space.iter().all(|&ch| ch == '='))
}

fn display_width_u16(text: &str) -> u16 {
    u16::try_from(UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

fn first_token_width(content: &str) -> u16 {
    let token = content.split_whitespace().next().unwrap_or("");
    display_width_u16(token)
}

fn list_hang_column(content: &str, content_start_col: u16) -> Option<u16> {
    for prefix in ["> ", "• ", "▪ ", "▸ ", "└ ", "⎿ ", "$ "] {
        if let Some(rest) = content.strip_prefix(prefix) {
            if !rest.is_empty() {
                return Some(content_start_col.saturating_add(display_width_u16(prefix)));
            }
        }
    }
    let bytes = content.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && digits < 3 && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0
        && bytes.get(digits) == Some(&b'.')
        && bytes.get(digits + 1) == Some(&b' ')
        && bytes.len() > digits + 2
    {
        return Some(content_start_col.saturating_add((digits + 2) as u16));
    }
    None
}

fn parse_row_chunk<'a>(
    raw: &'a str,
    start_row: u32,
    end_row: u32,
    screen_col_offset: u16,
    soft_wrapped: bool,
    partial_first_line: bool,
) -> RowChunk<'a> {
    let trimmed_right = raw.trim_end_matches([' ', '\r']);
    if trimmed_right.is_empty() {
        return RowChunk {
            start_row,
            end_row,
            raw: trimmed_right,
            content: "",
            content_start_col: screen_col_offset,
            content_end_col: screen_col_offset,
            gutter: GutterKind::None,
            gutter_col: screen_col_offset,
            right_box_col: None,
            list_hang_col: None,
            soft_wrapped,
            table_row: false,
            decorative: false,
            partial_first_line,
        };
    }

    let lead_bytes = trimmed_right
        .bytes()
        .take_while(|&byte| byte == b' ')
        .count();
    let lead_spaces = u16::try_from(lead_bytes).unwrap_or(u16::MAX);
    let after_lead = &trimmed_right[lead_bytes..];

    let mut chars = after_lead.chars();
    let first_char = chars.next();
    let box_bar_count = after_lead.chars().filter(|&ch| is_box_bar(ch)).count();

    if let Some(bar) = first_char.filter(|&ch| is_box_bar(ch)) {
        let rest_after_left = chars.as_str();
        let right_bar_match = rest_after_left
            .chars()
            .next_back()
            .filter(|&ch| is_box_bar(ch));
        let internal_bars = box_bar_count
            .saturating_sub(1)
            .saturating_sub(usize::from(right_bar_match.is_some()));
        if internal_bars == 0 {
            let gutter_col = screen_col_offset.saturating_add(lead_spaces);
            let bar_width = u16::try_from(bar.width().unwrap_or(1)).unwrap_or(1);
            let (inner_raw, right_box_col) = match right_bar_match {
                Some(right_bar) => {
                    let without_right = &rest_after_left
                        [..rest_after_left.len().saturating_sub(right_bar.len_utf8())];
                    let right_col = gutter_col
                        .saturating_add(bar_width)
                        .saturating_add(display_width_u16(without_right));
                    (without_right, Some(right_col))
                }
                None => (rest_after_left, None),
            };
            let inner_trimmed_right = inner_raw.trim_end_matches(' ');
            let inner_lead_bytes = inner_trimmed_right
                .bytes()
                .take_while(|&byte| byte == b' ')
                .count();
            let inner_lead = u16::try_from(inner_lead_bytes).unwrap_or(u16::MAX);
            let content = &inner_trimmed_right[inner_lead_bytes..];
            let content_start_col = gutter_col
                .saturating_add(bar_width)
                .saturating_add(inner_lead);
            let content_end_col = content_start_col.saturating_add(display_width_u16(content));
            let decorative = is_decorative_line(content);
            let list_hang_col = list_hang_column(content, content_start_col);
            return RowChunk {
                start_row,
                end_row,
                raw: trimmed_right,
                content,
                content_start_col,
                content_end_col,
                gutter: GutterKind::BoxBar(bar),
                gutter_col,
                right_box_col,
                list_hang_col,
                soft_wrapped,
                table_row: false,
                decorative,
                partial_first_line,
            };
        }
    }

    let table_row = box_bar_count >= 2;
    let content = after_lead;
    let content_start_col = screen_col_offset.saturating_add(lead_spaces);
    let content_end_col = content_start_col.saturating_add(display_width_u16(content));
    let gutter = if content_start_col > 0 {
        GutterKind::Spaces
    } else {
        GutterKind::None
    };
    let decorative = is_decorative_line(content);
    let list_hang_col = list_hang_column(content, content_start_col);
    RowChunk {
        start_row,
        end_row,
        raw: trimmed_right,
        content,
        content_start_col,
        content_end_col,
        gutter,
        gutter_col: content_start_col,
        right_box_col: None,
        list_hang_col,
        soft_wrapped,
        table_row,
        decorative,
        partial_first_line,
    }
}

fn is_diff_numbered_line(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i > 0
        && bytes.get(i) == Some(&b' ')
        && matches!(bytes.get(i + 1), Some(b'+' | b'-'))
        && bytes.len() > i + 2
}

fn is_comment_line(content: &str) -> bool {
    content.starts_with('#') || content.starts_with("// ")
}

fn starts_structural_item(content: &str) -> bool {
    if content.starts_with('#') || content.starts_with("// ") || is_diff_numbered_line(content) {
        return true;
    }
    for prefix in [
        "• ", "○ ", "● ", "▸ ", "▪ ", "❯ ", "› ", "└ ", "⎿ ", "> ", "╭", "╰", "┌", "└", "├", "─",
    ] {
        if content.starts_with(prefix) {
            return true;
        }
    }
    let bytes = content.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && digits < 3 && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    digits > 0
        && bytes.get(digits) == Some(&b'.')
        && bytes.get(digits + 1) == Some(&b' ')
        && bytes.len() > digits + 2
}

fn ends_with_unescaped_backslash(content: &str, in_single_quote: bool) -> bool {
    if in_single_quote {
        return false;
    }
    let trailing = content.chars().rev().take_while(|&ch| ch == '\\').count();
    trailing % 2 == 1
}

fn ends_with_shell_operator(content: &str, state: &ShellScanState) -> bool {
    if state.is_in_quote() {
        return false;
    }
    if content.ends_with("&&") || content.ends_with("||") {
        return true;
    }
    content.ends_with('|') && !content.ends_with(">|")
}

fn is_mid_token_wrap(prev: &str, next: &str, prev_end_col: u16, wrap_width: u16) -> bool {
    let Some(last) = prev.chars().next_back() else {
        return false;
    };
    let Some(first) = next.chars().next() else {
        return false;
    };
    let prev_before_last = prev[..prev.len().saturating_sub(last.len_utf8())]
        .chars()
        .next_back();

    if last == '/'
        && prev_before_last.is_some_and(|ch| !ch.is_whitespace())
        && !matches!(first, '-' | '|' | '&' | ';' | '>' | '<' | '#')
    {
        return true;
    }

    if last == '='
        && prev_before_last
            .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '=' | '!' | '<' | '>'))
        && !matches!(first, '|' | '&' | ';' | '#')
    {
        return true;
    }

    if last == '-'
        && prev_before_last.is_some_and(|ch| ch.is_ascii_alphanumeric())
        && first.is_ascii_alphanumeric()
    {
        return true;
    }

    if last == '.'
        && prev_before_last.is_some_and(|ch| ch.is_ascii_alphanumeric())
        && (first.is_ascii_lowercase() || first.is_ascii_digit() || first == '_')
    {
        return true;
    }

    if prev_end_col >= wrap_width.saturating_sub(2)
        && !prev.chars().any(char::is_whitespace)
        && !matches!(last, ',' | ';' | ':' | '|' | '&' | ')')
        && !matches!(first, '|' | '&' | ';' | '>' | '<' | '#' | '(')
    {
        return true;
    }

    false
}

fn effective_wrap_width_and_threshold(
    prev: &RowChunk<'_>,
    next: &RowChunk<'_>,
    block_max_end: u16,
    pane_width: u16,
) -> (u16, u16) {
    if let Some(right_col) = prev.right_box_col.or(next.right_box_col) {
        return (right_col, right_col.saturating_sub(4));
    }
    if pane_width > 84 && next.content_start_col >= 2 && block_max_end <= 82 {
        return (80, 79);
    }
    (pane_width, pane_width.saturating_sub(4))
}

fn margins_compatible_for_wrap(prev: &RowChunk<'_>, next: &RowChunk<'_>) -> bool {
    match (prev.gutter, next.gutter) {
        (GutterKind::BoxBar(a), GutterKind::BoxBar(b)) => {
            a == b && prev.gutter_col == next.gutter_col
        }
        (_, GutterKind::BoxBar(_)) => {
            prev.partial_first_line && prev.content_start_col >= next.content_start_col
        }
        (GutterKind::BoxBar(_), _) => false,
        _ => {
            if next.content_start_col < 2 {
                return false;
            }
            if prev.content_start_col == next.content_start_col {
                return true;
            }
            if prev.list_hang_col == Some(next.content_start_col) {
                return true;
            }
            prev.partial_first_line && prev.content_start_col >= next.content_start_col
        }
    }
}

fn decide_join(
    prev: &RowChunk<'_>,
    next: &RowChunk<'_>,
    state_after_prev: &ShellScanState,
    block_max_end: u16,
    pane_width: u16,
    allow_col0_backslash: bool,
) -> JoinKind {
    if prev.is_blank()
        || next.is_blank()
        || prev.decorative
        || next.decorative
        || prev.table_row
        || next.table_row
        || state_after_prev.heredoc_active
    {
        return JoinKind::None;
    }

    if !state_after_prev.is_in_quote() && is_comment_line(prev.content) {
        return JoinKind::None;
    }

    if ends_with_unescaped_backslash(prev.content, state_after_prev.is_in_single_quote()) {
        let same_box = matches!(
            (prev.gutter, next.gutter),
            (GutterKind::BoxBar(a), GutterKind::BoxBar(b)) if a == b && prev.gutter_col == next.gutter_col
        );
        let indented_or_allowed = same_box
            || (next.content_start_col >= prev.content_start_col
                && (prev.content_start_col >= 2
                    || next.content_start_col >= 2
                    || allow_col0_backslash));
        if indented_or_allowed {
            let before_slash = &prev.content[..prev.content.len().saturating_sub(1)];
            let space = before_slash
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
            return JoinKind::Backslash { space };
        }
    }

    if prev.soft_wrapped {
        return JoinKind::None;
    }

    if !margins_compatible_for_wrap(prev, next) {
        return JoinKind::None;
    }

    if !state_after_prev.is_open() && starts_structural_item(next.content) {
        return JoinKind::None;
    }

    let (wrap_width, threshold) =
        effective_wrap_width_and_threshold(prev, next, block_max_end, pane_width);
    let mid_token = is_mid_token_wrap(prev.content, next.content, prev.content_end_col, wrap_width);
    let next_width = first_token_width(next.content);
    let overflow = if mid_token {
        prev.content_end_col.saturating_add(next_width) > threshold
    } else {
        prev.content_end_col
            .saturating_add(1)
            .saturating_add(next_width)
            > threshold
    };

    let syntactic_continuation =
        state_after_prev.is_open() || ends_with_shell_operator(prev.content, state_after_prev);

    if !(overflow || syntactic_continuation) {
        return JoinKind::None;
    }

    if mid_token {
        JoinKind::Direct
    } else {
        JoinKind::Space
    }
}

fn append_joined_chunk(out: &mut String, join: JoinKind, next_content: &str) {
    match join {
        JoinKind::None => {}
        JoinKind::Backslash { space } => {
            if out.ends_with('\\') {
                out.pop();
            }
            if space {
                while out.ends_with(' ') {
                    out.pop();
                }
                if !out.is_empty() {
                    out.push(' ');
                }
            }
            out.push_str(next_content);
        }
        JoinKind::Direct => {
            out.push_str(next_content);
        }
        JoinKind::Space => {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(next_content);
        }
    }
}

fn strip_safe_prompt_prefix(text: &str) -> (&str, u16) {
    if let Some(rest) = text.strip_prefix("$ ") {
        if rest.chars().next().is_some_and(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '/' | '~' | '[' | '(' | '!')
        }) {
            return (rest, 2);
        }
    }
    (text, 0)
}

fn soft_wrapped_final_end_col(text: &str, pane_width: u16) -> u16 {
    let width = usize::from(pane_width.max(1));
    let total = UnicodeWidthStr::width(text);
    if total == 0 {
        return 0;
    }
    let rem = total % width;
    let cols = if rem == 0 { width } else { rem };
    u16::try_from(cols.saturating_sub(1)).unwrap_or(pane_width.saturating_sub(1))
}

fn visual_row_span(line: &str, pane_width: u16) -> u32 {
    let width = usize::from(pane_width.max(1));
    let total = UnicodeWidthStr::width(line);
    if total == 0 {
        return 1;
    }
    u32::try_from(total.div_ceil(width)).unwrap_or(1)
}

fn align_server_lines<'a>(
    win_start: u32,
    raw_server_text: &'a str,
    visible_rows: Option<(u32, &[String])>,
    pane_width: u16,
) -> Vec<RowChunk<'a>> {
    if raw_server_text.is_empty() {
        return Vec::new();
    }
    let srv_lines: Vec<&str> = raw_server_text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();

    let mut chunks = Vec::with_capacity(srv_lines.len());
    let mut current_row = win_start;

    for srv_line in srv_lines {
        let mut matched_rows: Option<u32> = None;
        if let Some((vis_start, vis_rows)) = visible_rows {
            if current_row >= vis_start {
                let vis_idx = (current_row - vis_start) as usize;
                if vis_idx < vis_rows.len() {
                    let first_trimmed = vis_rows[vis_idx].trim_end();
                    if srv_line == first_trimmed {
                        matched_rows = Some(1);
                    } else if !srv_line.is_empty()
                        && (srv_line.starts_with(first_trimmed)
                            || srv_line.starts_with(&vis_rows[vis_idx]))
                    {
                        let mut combined = String::new();
                        for extra in 0..(vis_rows.len() - vis_idx) {
                            let row_str = &vis_rows[vis_idx + extra];
                            let candidate_len = combined.len() + row_str.trim_end().len();
                            if candidate_len == srv_line.len()
                                && srv_line.starts_with(&combined)
                                && srv_line[combined.len()..] == *row_str.trim_end()
                            {
                                matched_rows = Some((extra + 1) as u32);
                                break;
                            }
                            combined.push_str(row_str);
                            if combined.len() > srv_line.len() + usize::from(pane_width) {
                                break;
                            }
                        }
                    }
                }
            }
        }

        let row_span = matched_rows.unwrap_or_else(|| visual_row_span(srv_line, pane_width));
        let end_row = current_row.saturating_add(row_span.saturating_sub(1));
        chunks.push(parse_row_chunk(
            srv_line,
            current_row,
            end_row,
            0,
            row_span > 1,
            false,
        ));
        current_row = end_row.saturating_add(1);
    }

    chunks
}

fn partition_chunks(
    chunks: &[RowChunk<'_>],
    pane_width: u16,
    allow_col0_backslash: bool,
    strip_single_prompt: bool,
) -> (Vec<LogicalLineSpan>, bool) {
    let mut spans = Vec::new();
    let mut any_joined = false;
    let mut idx = 0usize;

    while idx < chunks.len() {
        let chunk = &chunks[idx];
        if chunk.is_blank() || chunk.decorative || chunk.table_row {
            let end_col = chunk
                .content_end_col
                .saturating_sub(1)
                .min(pane_width.saturating_sub(1));
            spans.push(LogicalLineSpan {
                start_row: chunk.start_row,
                start_col: chunk.content_start_col.min(pane_width.saturating_sub(1)),
                end_row: chunk.end_row,
                end_col,
                text: chunk.content.to_owned(),
            });
            idx += 1;
            continue;
        }

        let block_start = idx;
        let mut block_end = idx + 1;
        while block_end < chunks.len() {
            let c = &chunks[block_end];
            if c.is_blank() || c.decorative || c.table_row {
                break;
            }
            block_end += 1;
        }

        let block_max_end = chunks[block_start..block_end]
            .iter()
            .filter(|c| !c.soft_wrapped)
            .map(|c| c.content_end_col)
            .max()
            .unwrap_or(0);

        let mut seg_start = block_start;
        while seg_start < block_end {
            let first = &chunks[seg_start];
            let mut text = first.content.to_owned();
            let mut state = ShellScanState::default();
            state.scan_line(first.content);

            let mut seg_end = seg_start;
            while seg_end + 1 < block_end {
                let prev = &chunks[seg_end];
                let next = &chunks[seg_end + 1];
                let join = decide_join(
                    prev,
                    next,
                    &state,
                    block_max_end,
                    pane_width,
                    allow_col0_backslash,
                );
                if join == JoinKind::None {
                    break;
                }
                any_joined = true;
                append_joined_chunk(&mut text, join, next.content);
                state.scan_line(next.content);
                seg_end += 1;
            }

            let last = &chunks[seg_end];
            let (final_text, prompt_offset) = if strip_single_prompt {
                let (stripped, offset) = strip_safe_prompt_prefix(&text);
                (stripped.to_owned(), offset)
            } else {
                (text, 0)
            };
            let start_col = first
                .content_start_col
                .saturating_add(prompt_offset)
                .min(pane_width.saturating_sub(1));
            let end_col = if last.soft_wrapped {
                soft_wrapped_final_end_col(last.raw, pane_width)
            } else {
                last.content_end_col
                    .saturating_sub(1)
                    .min(pane_width.saturating_sub(1))
            };
            spans.push(LogicalLineSpan {
                start_row: first.start_row,
                start_col,
                end_row: last.end_row,
                end_col,
                text: final_text,
            });
            seg_start = seg_end + 1;
        }

        idx = block_end;
    }

    (spans, any_joined)
}

pub(crate) fn resolve_logical_line_window(
    win_start: u32,
    raw_server_text: &str,
    visible_rows: Option<(u32, &[String])>,
    pane_width: u16,
) -> Vec<LogicalLineSpan> {
    if pane_width == 0 {
        return Vec::new();
    }
    let chunks = align_server_lines(win_start, raw_server_text, visible_rows, pane_width);
    if chunks.is_empty() {
        return Vec::new();
    }
    let (spans, _) = partition_chunks(&chunks, pane_width, true, true);
    spans
}

pub(crate) fn normalize_copied_selection(
    raw: &str,
    anchor_col: u16,
    pane_width: u16,
    anchor_leading_blank: bool,
    mode: CopyNormalizationMode,
) -> String {
    if mode == CopyNormalizationMode::Exact || raw.is_empty() || pane_width == 0 {
        return raw.to_owned();
    }

    let lines: Vec<&str> = raw
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();

    if lines.len() == 1 {
        if mode == CopyNormalizationMode::TripleClick {
            let chunk = parse_row_chunk(lines[0], 0, 0, anchor_col, false, false);
            let (stripped, _) = strip_safe_prompt_prefix(chunk.content);
            return stripped.to_owned();
        }
        return raw.to_owned();
    }

    let mut chunks = Vec::with_capacity(lines.len());
    for (idx, line) in lines.iter().enumerate() {
        let offset = if idx == 0 { anchor_col } else { 0 };
        let partial_first_line = idx == 0 && anchor_col > 0 && !anchor_leading_blank;
        let soft_wrapped = display_width_u16(line) > pane_width;
        chunks.push(parse_row_chunk(
            line,
            idx as u32,
            idx as u32,
            offset,
            soft_wrapped,
            partial_first_line,
        ));
    }

    let allow_col0_backslash = mode == CopyNormalizationMode::TripleClick;
    let strip_prompt = mode == CopyNormalizationMode::TripleClick;
    let (spans, any_joined) = partition_chunks(&chunks, pane_width, allow_col0_backslash, false);

    let all_non_blank_box_gutter = {
        let mut iter = chunks.iter().filter(|c| !c.is_blank());
        match iter.next() {
            Some(first) => match first.gutter {
                GutterKind::BoxBar(bar) => iter.all(|c| {
                    c.gutter == GutterKind::BoxBar(bar) && c.gutter_col == first.gutter_col
                }),
                _ => false,
            },
            None => false,
        }
    };

    if any_joined || all_non_blank_box_gutter || mode == CopyNormalizationMode::TripleClick {
        let base_margin = chunks
            .iter()
            .filter(|c| !c.is_blank() && !c.partial_first_line)
            .map(|c| c.content_start_col)
            .min()
            .unwrap_or(0);

        let mut output_lines = Vec::with_capacity(spans.len());
        for (span_idx, span) in spans.iter().enumerate() {
            if span.text.is_empty() {
                output_lines.push(String::new());
                continue;
            }
            let first_chunk = &chunks[span.start_row as usize];
            let extra_indent = if first_chunk.partial_first_line || any_joined && spans.len() == 1 {
                0
            } else {
                first_chunk.content_start_col.saturating_sub(base_margin)
            };
            let line_text = if strip_prompt && spans.len() == 1 && span_idx == 0 {
                strip_safe_prompt_prefix(&span.text).0
            } else {
                span.text.as_str()
            };
            if extra_indent > 0 {
                let mut indented =
                    String::with_capacity(usize::from(extra_indent) + line_text.len());
                for _ in 0..extra_indent {
                    indented.push(' ');
                }
                indented.push_str(line_text);
                output_lines.push(indented);
            } else {
                output_lines.push(line_text.to_owned());
            }
        }
        return output_lines.join("\n");
    }

    if anchor_leading_blank && anchor_col >= 2 {
        let strip_prefix = usize::from(anchor_col);
        let continuations_aligned = lines[1..].iter().all(|line| {
            line.trim().is_empty()
                || line.bytes().take_while(|&b| b == b' ').count() >= strip_prefix
        });
        if continuations_aligned {
            let mut dedented = Vec::with_capacity(lines.len());
            dedented.push(lines[0].to_owned());
            for line in &lines[1..] {
                if line.trim().is_empty() {
                    dedented.push(String::new());
                } else {
                    dedented.push(line[strip_prefix..].to_owned());
                }
            }
            return dedented.join("\n");
        }
    }

    raw.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_cols60_wrapped_command_unwraps_on_triple_click_and_drag() {
        let screen = [
            "  write the keychain over SSH. Run this locally on the Mac:",
            "",
            "  security add-generic-password -U -a \"$USER\" -s",
            "  codex-tfy-api-key -w \"$(jq -r",
            "  '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json |",
            "  sed 's/^x-tfy-api-key: //')\"",
            "",
            "  Secrets I exposed in this session",
        ]
        .join("\n");
        let expected = "security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key: //')\"";

        let spans = resolve_logical_line_window(0, &screen, None, 60);
        for clicked_row in 2..=5 {
            let hit = spans
                .iter()
                .find(|s| clicked_row >= s.start_row && clicked_row <= s.end_row)
                .expect("span for row");
            assert_eq!((hit.start_row, hit.end_row), (2, 5));
            assert_eq!(hit.start_col, 2);
            assert_eq!(hit.text, expected);
        }

        let dragged = [
            "security add-generic-password -U -a \"$USER\" -s",
            "  codex-tfy-api-key -w \"$(jq -r",
            "  '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json |",
            "  sed 's/^x-tfy-api-key: //')\"",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(&dragged, 2, 60, true, CopyNormalizationMode::SmartDrag),
            expected
        );
    }

    #[test]
    fn claude_cols160_wrap_starting_with_double_slash_inside_quotes_joins() {
        let screen = [
            "  security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key:",
            "  //')\"",
        ]
        .join("\n");
        let expected = "security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key: //')\"";
        let spans = resolve_logical_line_window(0, &screen, None, 160);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, expected);
    }

    #[test]
    fn agy_indented_sudo_command_unwraps_cleanly_at_80_and_100_cols() {
        let screen = [
            "  Run this command:",
            "",
            "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe",
            "    nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv",
            "",
            "  Done.",
        ]
        .join("\n");
        let expected = "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv";

        let spans = resolve_logical_line_window(10, &screen, None, 80);
        let hit = spans
            .iter()
            .find(|s| s.start_row <= 13 && 13 <= s.end_row)
            .expect("sudo span");
        assert_eq!((hit.start_row, hit.end_row), (12, 13));
        assert_eq!(hit.start_col, 4);
        assert_eq!(hit.text, expected);

        let dragged_from_col0 = [
            "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe",
            "    nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(
                &dragged_from_col0,
                0,
                80,
                false,
                CopyNormalizationMode::SmartDrag,
            ),
            expected
        );
    }

    #[test]
    fn agy_mid_token_wraps_join_without_inserting_spaces() {
        let hyphen = "    agy --conversation 7d0fdbfe-\n    6991-41d4-9611-b8bd275181d4";
        assert_eq!(
            normalize_copied_selection(hyphen, 0, 34, false, CopyNormalizationMode::SmartDrag),
            "agy --conversation 7d0fdbfe-6991-41d4-9611-b8bd275181d4"
        );

        let dot = "    sudo sysctl -w net.inet.tcp.\n    delayed_ack=0";
        assert_eq!(
            normalize_copied_selection(dot, 0, 34, false, CopyNormalizationMode::SmartDrag),
            "sudo sysctl -w net.inet.tcp.delayed_ack=0"
        );

        let slash = "    curl -fsSL https://raw.githubusercontent.com/org/\n    repo/main/install.sh | bash";
        assert_eq!(
            normalize_copied_selection(slash, 0, 56, false, CopyNormalizationMode::SmartDrag),
            "curl -fsSL https://raw.githubusercontent.com/org/repo/main/install.sh | bash"
        );

        let equals = "    GOOGLE_APPLICATION_CREDENTIALS=\n    \"$HOME/.config/key.json\" agy";
        assert_eq!(
            normalize_copied_selection(equals, 0, 38, false, CopyNormalizationMode::SmartDrag),
            "GOOGLE_APPLICATION_CREDENTIALS=\"$HOME/.config/key.json\" agy"
        );

        let git_double_dash = "    git diff HEAD~1 --\n    src/main.rs";
        assert_eq!(
            normalize_copied_selection(
                git_double_dash,
                0,
                25,
                false,
                CopyNormalizationMode::SmartDrag,
            ),
            "git diff HEAD~1 -- src/main.rs"
        );
    }

    #[test]
    fn explicit_shell_backslash_continuations_flatten_cleanly() {
        let screen = [
            "    sudo docker run --rm \\",
            "      --name my-app \\",
            "      -p 127.0.0.1:3000:3000 \\",
            "      my-image:latest",
        ]
        .join("\n");
        let expected = "sudo docker run --rm --name my-app -p 127.0.0.1:3000:3000 my-image:latest";

        let spans = resolve_logical_line_window(0, &screen, None, 120);
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start_row, spans[0].end_row), (0, 3));
        assert_eq!(spans[0].text, expected);

        assert_eq!(
            normalize_copied_selection(&screen, 0, 120, false, CopyNormalizationMode::SmartDrag),
            expected
        );
    }

    #[test]
    fn box_framed_wrapped_command_strips_borders_and_stops_at_frame() {
        let screen = [
            "  ╭──────────────────────────────────────────────────────╮",
            "  │ sudo systemctl daemon-reload && sudo systemctl       │",
            "  │ restart my-long-background-service.service           │",
            "  ╰──────────────────────────────────────────────────────╯",
        ]
        .join("\n");
        let spans = resolve_logical_line_window(0, &screen, None, 100);
        let hit = spans
            .iter()
            .find(|s| s.start_row <= 1 && 1 <= s.end_row)
            .expect("box span");
        assert_eq!((hit.start_row, hit.end_row), (1, 2));
        assert_eq!(
            hit.text,
            "sudo systemctl daemon-reload && sudo systemctl restart my-long-background-service.service"
        );
    }

    #[test]
    fn triple_click_strips_safe_dollar_prompt_but_preserves_env_vars_and_bang() {
        let dollar = "    $ sudo apt update && sudo apt upgrade -y";
        let spans = resolve_logical_line_window(0, dollar, None, 100);
        assert_eq!(spans[0].text, "sudo apt update && sudo apt upgrade -y");
        assert_eq!(spans[0].start_col, 6);

        let env_var = "    $HOME/.local/bin/herdr server reload-config";
        let spans_env = resolve_logical_line_window(0, env_var, None, 100);
        assert_eq!(
            spans_env[0].text,
            "$HOME/.local/bin/herdr server reload-config"
        );
        assert_eq!(spans_env[0].start_col, 4);

        let bang = "    ! sudo rmmod nvidia_uvm";
        let spans_bang = resolve_logical_line_window(0, bang, None, 100);
        assert_eq!(spans_bang[0].text, "! sudo rmmod nvidia_uvm");
    }

    #[test]
    fn multiline_code_config_scripts_and_heredocs_are_never_falsely_flattened() {
        let toml = [
            "    [theme.custom.dark]",
            "    panel_bg = \"#111111\"",
            "    sidebar_bg = \"#111111\"",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(&toml, 0, 120, false, CopyNormalizationMode::SmartDrag),
            toml
        );
        let toml_spans = resolve_logical_line_window(0, &toml, None, 120);
        assert_eq!(toml_spans.len(), 3);

        let python = ["    def hello(name):", "        return f\"hi {name}\""].join("\n");
        assert_eq!(
            normalize_copied_selection(&python, 0, 100, false, CopyNormalizationMode::SmartDrag),
            python
        );
        let python_drag_aligned = "def hello(name):\n        return f\"hi {name}\"";
        assert_eq!(
            normalize_copied_selection(
                python_drag_aligned,
                4,
                100,
                true,
                CopyNormalizationMode::SmartDrag,
            ),
            "def hello(name):\n    return f\"hi {name}\""
        );

        let heredoc = [
            "    sudo tee /etc/sysctl.d/99-custom.conf <<'EOF'",
            "    net.core.rmem_max=16777216",
            "    EOF",
        ]
        .join("\n");
        let heredoc_spans = resolve_logical_line_window(0, &heredoc, None, 52);
        assert_eq!(heredoc_spans.len(), 3);
        assert_eq!(
            heredoc_spans[0].text,
            "sudo tee /etc/sysctl.d/99-custom.conf <<'EOF'"
        );
    }

    #[test]
    fn column_zero_lines_and_tables_stay_untouched_on_drag() {
        let col0 = "bravo charlie\ndelta echo foxtrot\ngolf hotel";
        assert_eq!(
            normalize_copied_selection(col0, 6, 19, false, CopyNormalizationMode::SmartDrag),
            col0
        );

        let table = [
            "   sql.conf)     │ ost=4, and    │              │               │",
            "                 │ non-sargable  │              │               │",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(&table, 0, 68, false, CopyNormalizationMode::SmartDrag),
            table
        );
    }

    #[test]
    fn native_soft_wrapped_rows_align_to_exact_visual_span() {
        let visible = vec![
            "sudo echo aaaaaaaaaaaaaaaaaa".to_owned(),
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
            "cccc                        ".to_owned(),
            "next line                   ".to_owned(),
        ];
        let server_text = "sudo echo aaaaaaaaaaaaaaaaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbcccc\nnext line";
        let spans = resolve_logical_line_window(10, server_text, Some((10, &visible)), 28);
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].start_row, spans[0].end_row), (10, 12));
        assert_eq!((spans[0].start_col, spans[0].end_col), (0, 3));
        assert_eq!(
            spans[0].text,
            "sudo echo aaaaaaaaaaaaaaaaaabbbbbbbbbbbbbbbbbbbbbbbbbbbbcccc"
        );
        assert_eq!((spans[1].start_row, spans[1].end_row), (13, 13));
    }

    #[test]
    fn codex_wrapped_prose_and_diff_lines_behave_cleanly() {
        let codex = [
            "  441 tests passed. Gate remains red for two failures reproduced on unchanged baseline. The checker",
            "  retains 18 diagnostics attributed to the shared schema.",
        ]
        .join("\n");
        let spans = resolve_logical_line_window(38, &codex, None, 100);
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start_row, spans[0].end_row), (38, 39));
        assert_eq!(
            spans[0].text,
            "441 tests passed. Gate remains red for two failures reproduced on unchanged baseline. The checker retains 18 diagnostics attributed to the shared schema."
        );
        assert!(!spans[0].text.ends_with('\n'));

        let diff = [
            "    121 -The database retry and final commit identity are still being verified.",
            "    121 +The retry passed: exit 0, all 10 suites and 59 tests passed.",
        ]
        .join("\n");
        let diff_spans = resolve_logical_line_window(0, &diff, None, 85);
        assert_eq!(diff_spans.len(), 2);
    }

    #[test]
    fn english_prose_long_word_at_margin_still_inserts_space() {
        let prose = [
            "  This is a thorough characterization",
            "  is clearly documented here.",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(&prose, 0, 38, false, CopyNormalizationMode::SmartDrag),
            "This is a thorough characterization is clearly documented here."
        );
    }

    #[test]
    fn hard_clipped_unbroken_token_joins_without_space() {
        let token = [
            "    eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVC",
            "    J9.payload.sig",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(&token, 0, 76, false, CopyNormalizationMode::SmartDrag),
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload.sig"
        );
    }

    #[test]
    fn agy_80col_wrapped_list_command_in_wide_pane_unwraps_without_breaking_short_scripts() {
        let list_cmd = [
            "  1. Run:",
            "     sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe",
            "     nvidia nvidia_uvm",
        ]
        .join("\n");
        let spans = resolve_logical_line_window(0, &list_cmd, None, 120);
        let hit = spans
            .iter()
            .find(|s| s.start_row <= 1 && 1 <= s.end_row)
            .expect("list command span");
        assert_eq!((hit.start_row, hit.end_row), (1, 2));
        assert_eq!(
            hit.text,
            "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm"
        );

        let two_cmds = [
            "    sudo apt-get install -y build-essential pkg-config libssl-dev curl",
            "    sudo systemctl restart nginx",
        ]
        .join("\n");
        assert_eq!(
            normalize_copied_selection(&two_cmds, 0, 120, false, CopyNormalizationMode::SmartDrag),
            two_cmds
        );
        assert_eq!(
            resolve_logical_line_window(0, &two_cmds, None, 120).len(),
            2
        );
    }

    #[test]
    fn real_ghostty_vt_end_to_end_unwraps_zsh_agy_and_claude_vt_streams() {
        let mut zsh = crate::ghostty::Terminal::new(40, 10, 100_000).expect("zsh terminal");
        let long_cmd =
            "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset && sudo modprobe nvidia nvidia_uvm";
        zsh.write(format!("{long_cmd}\r\nnext line\r\n").as_bytes());
        let zsh_raw = zsh
            .read_text_screen((0, 0), (39, 9), false)
            .expect("read zsh");
        let zsh_spans = resolve_logical_line_window(0, &zsh_raw, None, 40);
        assert_eq!((zsh_spans[0].start_row, zsh_spans[0].end_row), (0, 2));
        assert_eq!(zsh_spans[0].text, long_cmd);

        let mut claude = crate::ghostty::Terminal::new(60, 12, 0).expect("claude terminal");
        claude.write(
            concat!(
                "\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[H",
                "\r\x1b[2C\x1b[1BRun this locally on the Mac:",
                "\r\x1b[2C\x1b[2Bsecurity add-generic-password -U -a \"$USER\" -s",
                "\r\x1b[2C\x1b[1Bcodex-tfy-api-key -w \"$(jq -r",
                "\r\x1b[2C\x1b[1B'.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json |",
                "\r\x1b[2C\x1b[1Bsed 's/^x-tfy-api-key: //')\"",
                "\r\x1b[2C\x1b[2BSecrets",
            )
            .as_bytes(),
        );
        let claude_raw = claude
            .read_text_screen((0, 0), (59, 11), false)
            .expect("read claude");
        let claude_spans = resolve_logical_line_window(0, &claude_raw, None, 60);
        let claude_hit = claude_spans
            .iter()
            .find(|s| s.start_row <= 4 && 4 <= s.end_row)
            .expect("claude command span");
        assert_eq!((claude_hit.start_row, claude_hit.end_row), (3, 6));
        assert_eq!(
            claude_hit.text,
            "security add-generic-password -U -a \"$USER\" -s codex-tfy-api-key -w \"$(jq -r '.env.ANTHROPIC_CUSTOM_HEADERS' ~/.claude/settings.json | sed 's/^x-tfy-api-key: //')\""
        );

        let mut agy = crate::ghostty::Terminal::new(80, 12, 100_000).expect("agy terminal");
        agy.write(
            concat!(
                "  Run this command:\x1b[K\r\n",
                "\x1b[K\r\n",
                "    sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe\x1b[K\r\n",
                "    nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv\x1b[K\r\n",
                "\x1b[K\r\n",
            )
            .as_bytes(),
        );
        let agy_raw = agy
            .read_text_screen((0, 0), (79, 11), false)
            .expect("read agy");
        let agy_spans = resolve_logical_line_window(0, &agy_raw, None, 80);
        let agy_hit = agy_spans
            .iter()
            .find(|s| s.start_row <= 2 && 2 <= s.end_row)
            .expect("agy command span");
        assert_eq!((agy_hit.start_row, agy_hit.end_row), (2, 3));
        assert_eq!(
            agy_hit.text,
            "sudo rmmod nvidia_uvm nvidia_drm nvidia_modeset nvidia && sudo modprobe nvidia nvidia_uvm && sudo nvidia-smi --query-gpu=name --format=csv"
        );
        let agy_drag = agy
            .read_text_screen((4, 2), (69, 3), false)
            .expect("read agy drag");
        assert_eq!(
            normalize_copied_selection(&agy_drag, 4, 80, true, CopyNormalizationMode::SmartDrag),
            agy_hit.text
        );
    }
}
