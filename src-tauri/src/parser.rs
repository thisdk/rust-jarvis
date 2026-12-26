use std::collections::VecDeque;

use crate::models::{ChatMessage, MegaphoneMessage};

const ANCHOR_MARKER: &str = "玩家的消息";
const MIN_BLOCK_SCORE: f32 = 0.45;
const MAX_CONTINUATION_LINES: usize = 2;
const MAX_CHAT_HISTORY: usize = 2;
const MAX_CHAT_VISIBLE_LINES: usize = 8;

/// Vertical span of an isolated chat line on the synthesized white-text canvas (pre-upscale).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatLineSlot {
    pub y_min: u32,
    pub y_max: u32,
}

/// Bounding-box text element produced by OCR, independent of the OCR backend.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedBlock {
    pub text: String,
    pub score: f32,
    pub x_min: u32,
    pub y_min: u32,
    pub x_max: u32,
    pub y_max: u32,
}

impl DetectedBlock {
    fn height(&self) -> f32 {
        self.y_max.saturating_sub(self.y_min).max(1) as f32
    }

    fn y_center(&self) -> f32 {
        (self.y_min as f32 + self.y_max as f32) * 0.5
    }
}

#[derive(Debug, Clone)]
struct TextLine {
    text: String,
    avg_score: f32,
    x_min: u32,
    y_min: u32,
    x_max: u32,
    y_max: u32,
    y_center: f32,
    height: f32,
}

fn join_inline_blocks(blocks: &[&DetectedBlock]) -> String {
    let mut out = String::new();
    let mut prev_x_max: Option<u32> = None;
    let mut prev_h: f32 = 16.0;

    for block in blocks {
        let piece = block.text.trim();
        if piece.is_empty() {
            continue;
        }
        if let Some(px) = prev_x_max {
            let gap = block.x_min.saturating_sub(px) as f32;
            let avg_h = (prev_h + block.height()) * 0.5;
            if gap > avg_h * 0.30 {
                out.push(' ');
            }
        }
        out.push_str(piece);
        prev_x_max = Some(block.x_max);
        prev_h = block.height();
    }
    out
}

fn group_into_lines(blocks: &[DetectedBlock]) -> Vec<TextLine> {
    let mut valid: Vec<&DetectedBlock> = blocks
        .iter()
        .filter(|b| b.score >= MIN_BLOCK_SCORE && !b.text.trim().is_empty())
        .collect();

    valid.sort_by(|a, b| {
        a.y_center()
            .partial_cmp(&b.y_center())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x_min.cmp(&b.x_min))
    });

    let mut groups: Vec<Vec<&DetectedBlock>> = Vec::new();
    for block in valid {
        let b_cy = block.y_center();
        let b_h = block.height();

        if let Some(last_group) = groups.last_mut() {
            let group_y_min = last_group
                .iter()
                .map(|b| b.y_min)
                .min()
                .unwrap_or(block.y_min) as f32;
            let group_y_max = last_group
                .iter()
                .map(|b| b.y_max)
                .max()
                .unwrap_or(block.y_max) as f32;
            let group_h = (group_y_max - group_y_min).max(1.0);
            let line_cy = 0.5 * (group_y_min + group_y_max);
            let min_h = b_h.min(group_h);
            let tol = 0.45 * min_h.max(8.0);
            let overlap = (group_y_max.min(block.y_max as f32)
                - group_y_min.max(block.y_min as f32))
                .max(0.0);
            if (b_cy - line_cy).abs() <= tol && overlap >= 0.30 * min_h {
                last_group.push(block);
                continue;
            }
        }
        groups.push(vec![block]);
    }

    groups
        .into_iter()
        .filter_map(|mut group| {
            group.sort_by_key(|b| b.x_min);
            let text = join_inline_blocks(&group);
            if text.trim().is_empty() {
                return None;
            }
            let x_min = group.iter().map(|b| b.x_min).min().unwrap_or(0);
            let y_min = group.iter().map(|b| b.y_min).min().unwrap_or(0);
            let x_max = group.iter().map(|b| b.x_max).max().unwrap_or(0);
            let y_max = group.iter().map(|b| b.y_max).max().unwrap_or(0);
            let avg_score = group.iter().map(|b| b.score).sum::<f32>() / group.len() as f32;
            let height = y_max.saturating_sub(y_min).max(1) as f32;
            let y_center = (y_min as f32 + y_max as f32) * 0.5;
            Some(TextLine {
                text,
                avg_score,
                x_min,
                y_min,
                x_max,
                y_max,
                y_center,
                height,
            })
        })
        .collect()
}

fn find_anchor_split(line: &str) -> Option<(usize, usize)> {
    if let Some(idx) = line.find(ANCHOR_MARKER) {
        return Some((idx, idx + ANCHOR_MARKER.len()));
    }

    // Fallback when OCR inserts stray spaces inside "玩家的消息"
    let mut compact = String::with_capacity(line.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(line.len());
    for (byte_idx, ch) in line.char_indices() {
        if !ch.is_whitespace() {
            compact.push(ch);
            byte_map.push((byte_idx, byte_idx + ch.len_utf8()));
        }
    }
    if let Some(compact_idx) = compact.find(ANCHOR_MARKER) {
        let start_char = compact[..compact_idx].chars().count();
        let marker_chars = ANCHOR_MARKER.chars().count();
        let end_char = start_char + marker_chars;
        let orig_start = byte_map.get(start_char)?.0;
        let orig_end = byte_map.get(end_char.saturating_sub(1))?.1;
        return Some((orig_start, orig_end));
    }

    None
}

fn append_wrapped_line(acc: &mut String, next: &str) {
    let trimmed = next.trim();
    if trimmed.is_empty() {
        return;
    }
    if acc.is_empty() {
        acc.push_str(trimmed);
        return;
    }
    let needs_space = acc
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && trimmed
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    if needs_space {
        acc.push(' ');
    }
    acc.push_str(trimmed);
}

/// Extracts a MapleStory megaphone banner message from OCR detected blocks.
pub fn parse_megaphone_blocks(blocks: &[DetectedBlock]) -> Option<MegaphoneMessage> {
    let lines = group_into_lines(blocks);
    if lines.is_empty() {
        return None;
    }

    let (anchor_idx, (split_start, split_end)) = lines
        .iter()
        .enumerate()
        .find_map(|(idx, line)| find_anchor_split(&line.text).map(|pos| (idx, pos)))?;

    let anchor_line = &lines[anchor_idx];
    let sender = anchor_line.text[..split_start].trim().to_string();
    if sender.is_empty() {
        return None;
    }

    let mut content = anchor_line.text[split_end..]
        .trim_start()
        .trim_start_matches([':', '：'])
        .trim()
        .to_string();

    let mut raw_parts = vec![anchor_line.text.clone()];
    let mut total_score = anchor_line.avg_score;
    let mut line_count = 1usize;
    let mut prev_y_max = anchor_line.y_max;
    let max_gap_y = (anchor_line.height * 0.9).max(12.0) as u32;
    let min_h = anchor_line.height * 0.6;
    let max_h = anchor_line.height * 1.45;

    for candidate in lines.iter().skip(anchor_idx + 1).take(MAX_CONTINUATION_LINES) {
        if find_anchor_split(&candidate.text).is_some() {
            break;
        }
        // Only merge lines tightly aligned vertically, horizontally, and in font size with the banner.
        let gap_y = candidate.y_min.saturating_sub(prev_y_max);
        let overlaps_x =
            candidate.x_max >= anchor_line.x_min && candidate.x_min <= anchor_line.x_max;
        let similar_height = candidate.height >= min_h && candidate.height <= max_h;
        if gap_y > max_gap_y
            || !overlaps_x
            || !similar_height
            || (candidate.y_center - anchor_line.y_center) <= 0.0
        {
            break;
        }
        append_wrapped_line(&mut content, &candidate.text);
        raw_parts.push(candidate.text.clone());
        total_score += candidate.avg_score;
        line_count += 1;
        prev_y_max = candidate.y_max;
    }

    if content.is_empty() {
        return None;
    }

    Some(MegaphoneMessage {
        sender,
        content,
        raw_text: raw_parts.join("\n"),
        confidence: total_score / line_count as f32,
    })
}

/// Result emitted by [`MegaphoneTracker::update`].
#[derive(Debug, Clone, PartialEq)]
pub struct TrackerUpdate {
    pub current: Option<MegaphoneMessage>,
    pub is_new_alert: bool,
}

/// Multi-frame consensus tracker that filters single-frame OCR errors (damage numbers,
/// particle occlusion) before confirming a banner message, and clears after
/// `clear_after_misses` consecutive empty frames.
#[derive(Debug, Clone)]
pub struct MegaphoneTracker {
    recent: VecDeque<MegaphoneMessage>,
    confirmed: Option<MegaphoneMessage>,
    last_alerted_key: Option<(String, String)>,
    miss_count: u32,
    confirm_frames: usize,
    window_size: usize,
    clear_after_misses: u32,
}

impl Default for MegaphoneTracker {
    fn default() -> Self {
        Self::new(2, 3)
    }
}

impl MegaphoneTracker {
    pub fn new(confirm_frames: usize, clear_after_misses: u32) -> Self {
        let confirm = confirm_frames.max(1);
        Self {
            recent: VecDeque::with_capacity(confirm.max(3)),
            confirmed: None,
            last_alerted_key: None,
            miss_count: 0,
            confirm_frames: confirm,
            window_size: confirm.max(3),
            clear_after_misses: clear_after_misses.max(1),
        }
    }

    pub fn update(&mut self, detected: Option<MegaphoneMessage>) -> TrackerUpdate {
        let mut is_new_alert = false;

        match detected {
            Some(msg) => {
                self.miss_count = 0;
                self.recent.push_back(msg.clone());
                while self.recent.len() > self.window_size {
                    self.recent.pop_front();
                }

                let matches = self
                    .recent
                    .iter()
                    .filter(|item| item.sender == msg.sender && item.content == msg.content)
                    .count();

                if matches >= self.confirm_frames {
                    let key = (msg.sender.clone(), msg.content.clone());
                    self.confirmed = Some(msg);
                    if self.last_alerted_key.as_ref() != Some(&key) {
                        self.last_alerted_key = Some(key);
                        is_new_alert = true;
                    }
                }
            }
            None => {
                self.miss_count += 1;
                if self.confirmed.is_some() {
                    if self.miss_count >= self.clear_after_misses {
                        self.clear();
                    }
                } else if self.miss_count >= 2 {
                    self.recent.clear();
                }
            }
        }

        TrackerUpdate {
            current: self.confirmed.clone(),
            is_new_alert,
        }
    }

    pub fn clear(&mut self) {
        self.recent.clear();
        self.confirmed = None;
        self.last_alerted_key = None;
        self.miss_count = 0;
    }

    pub fn is_pending(&self) -> bool {
        if self.confirmed.is_some() && self.miss_count > 0 {
            return true;
        }
        match (self.recent.back(), &self.confirmed) {
            (Some(last), Some(conf)) => {
                last.sender != conf.sender || last.content != conf.content
            }
            (Some(_), None) => true,
            (None, _) => false,
        }
    }

    pub fn current(&self) -> Option<&MegaphoneMessage> {
        self.confirmed.as_ref()
    }
}

fn strip_leading_medal_tag(s: &str) -> &str {
    if let Some(inner) = s.strip_prefix('<') {
        if let Some((_, rest)) = inner.split_once('>') {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    } else if let Some(inner) = s.strip_prefix('《') {
        if let Some((_, rest)) = inner.split_once('》') {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    s
}

/// Splits a recognized chat line into `(Some(sender), content)` when a speaker prefix is detected,
/// or `(None, full_line)` for system announcements and continuation lines.
pub fn split_chat_sender_content(line: &str) -> (Option<String>, String) {
    let trimmed = line.trim();
    let Some(sep_idx) = trimmed.find([':', '：']) else {
        return (None, trimmed.to_string());
    };

    let sep_len = trimmed[sep_idx..].chars().next().map_or(1, char::len_utf8);
    let left = trimmed[..sep_idx].trim();
    let right = trimmed[sep_idx + sep_len..].trim();

    if left.is_empty()
        || right.is_empty()
        || left.eq_ignore_ascii_case("http")
        || left.eq_ignore_ascii_case("https")
        || left.eq_ignore_ascii_case("ftp")
    {
        return (None, trimmed.to_string());
    }

    let after_medal = strip_leading_medal_tag(left);
    let candidate = after_medal
        .trim_end_matches(|c: char| matches!(c, '@' | '©' | '®' | '°' | '•' | '·' | '|' | '｜'))
        .trim();

    let has_sentence_punct = candidate.chars().any(|c| {
        matches!(
            c,
            '，' | ','
                | '。'
                | '！'
                | '!'
                | '？'
                | '?'
                | '('
                | ')'
                | '（'
                | '）'
                | '、'
                | ';'
                | '；'
                | '"'
        )
    });

    if candidate.is_empty() || candidate.chars().count() > 20 || has_sentence_punct {
        return (None, trimmed.to_string());
    }

    (Some(candidate.to_string()), right.to_string())
}

/// Extracts ordered chat lines from the bottom-left chat box OCR blocks.
pub fn parse_chat_lines(blocks: &[DetectedBlock]) -> Vec<String> {
    let mut lines: Vec<String> = group_into_lines(blocks)
        .into_iter()
        .map(|l| l.text.trim().to_string())
        .filter(|t| t.chars().filter(|c| !c.is_whitespace()).count() >= 2)
        .collect();

    if lines.len() > MAX_CHAT_VISIBLE_LINES {
        let excess = lines.len() - MAX_CHAT_VISIBLE_LINES;
        lines.drain(..excess);
    }
    lines
}

/// Assigns OCR blocks onto pre-segmented vertical chat slots so adjacent users never merge.
pub fn parse_chat_lines_by_slots(
    blocks: &[DetectedBlock],
    slots: &[ChatLineSlot],
    scale: f32,
) -> Vec<String> {
    if slots.is_empty() || scale <= 0.0 {
        return Vec::new();
    }

    struct ScaledSlot {
        y0: f32,
        y1: f32,
        cy: f32,
        h: f32,
    }

    let scaled: Vec<ScaledSlot> = slots
        .iter()
        .map(|s| {
            let y0 = (s.y_min as f32) * scale;
            let y1 = (s.y_max as f32) * scale;
            ScaledSlot {
                y0,
                y1,
                cy: 0.5 * (y0 + y1),
                h: (y1 - y0).max(12.0),
            }
        })
        .collect();

    let mut buckets: Vec<Vec<&DetectedBlock>> = vec![Vec::new(); scaled.len()];

    for block in blocks {
        if block.score < MIN_BLOCK_SCORE || block.text.trim().is_empty() {
            continue;
        }
        let b_cy = block.y_center();
        let Some((best_idx, _)) = scaled.iter().enumerate().min_by(|(_, a), (_, b)| {
            (b_cy - a.cy)
                .abs()
                .partial_cmp(&(b_cy - b.cy).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        }) else {
            continue;
        };

        let slot = &scaled[best_idx];
        if (b_cy - slot.cy).abs() > slot.h * 1.25 {
            continue;
        }
        if best_idx > 0 {
            let upper_mid = 0.5 * (scaled[best_idx - 1].y1 + slot.y0);
            if b_cy < upper_mid {
                continue;
            }
        }
        if best_idx + 1 < scaled.len() {
            let lower_mid = 0.5 * (slot.y1 + scaled[best_idx + 1].y0);
            if b_cy > lower_mid {
                continue;
            }
        }

        buckets[best_idx].push(block);
    }

    let mut lines: Vec<String> = buckets
        .into_iter()
        .filter_map(|mut bucket| {
            if bucket.is_empty() {
                return None;
            }
            bucket.sort_by_key(|b| b.x_min);
            let text = join_inline_blocks(&bucket).trim().to_string();
            if text.chars().filter(|c| !c.is_whitespace()).count() < 2 {
                return None;
            }
            Some(text)
        })
        .collect();

    if lines.len() > MAX_CHAT_VISIBLE_LINES {
        let excess = lines.len() - MAX_CHAT_VISIBLE_LINES;
        lines.drain(..excess);
    }
    lines
}

fn normalize_chat_chars(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '：' => ':',
            '，' => ',',
            '。' => '.',
            '！' => '!',
            '？' => '?',
            '（' => '(',
            '）' => ')',
            _ => c,
        })
        .collect()
}

fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn lines_similar(a: &str, b: &str) -> bool {
    let va = normalize_chat_chars(a);
    let vb = normalize_chat_chars(b);
    if va.is_empty() || vb.is_empty() {
        return false;
    }
    if va == vb {
        return true;
    }
    let max_len = va.len().max(vb.len());
    // Short lines (e.g. "玩家A: 1" vs "玩家A: 2") must match exactly so single-digit answers are distinct.
    if max_len < 12 {
        return false;
    }
    let dist = levenshtein_chars(&va, &vb);
    let max_allowed = (max_len / 5).clamp(1, 3);
    dist <= max_allowed
}

fn snapshots_similar(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| lines_similar(x, y))
}

fn extract_appended_lines<'a>(baseline: &[String], curr: &'a [String]) -> &'a [String] {
    if baseline.is_empty() {
        return curr;
    }

    let max_k = baseline.len().min(curr.len());
    let min_k = if baseline.len() == 1 || curr.len() == 1 {
        1
    } else {
        2
    };

    for k in (min_k..=max_k).rev() {
        let base_suffix = &baseline[baseline.len() - k..];
        let curr_prefix = &curr[..k];
        if base_suffix
            .iter()
            .zip(curr_prefix.iter())
            .all(|(b, c)| lines_similar(b, c))
        {
            return &curr[k..];
        }
    }

    // Fallback when middle lines were transiently corrupted by background silhouettes:
    // anchor on the last 2 baseline lines anywhere in `curr`.
    if let Some(last_base) = baseline.last() {
        for j in (0..curr.len()).rev() {
            if lines_similar(last_base, &curr[j]) {
                let prev_matches = baseline.len() < 2
                    || (j > 0 && lines_similar(&baseline[baseline.len() - 2], &curr[j - 1]));
                if prev_matches {
                    return &curr[j + 1..];
                }
            }
        }
    }

    if max_k >= 1 && lines_similar(&baseline[baseline.len() - 1], &curr[0]) {
        return &curr[1..];
    }

    curr
}

fn extract_appended_lines_strict_overlap<'a>(
    baseline: &[String],
    curr: &'a [String],
) -> Option<&'a [String]> {
    let max_k = baseline.len().min(curr.len());
    if max_k < 2 {
        return None;
    }

    for k in (2..=max_k).rev() {
        let base_suffix = &baseline[baseline.len() - k..];
        let curr_prefix = &curr[..k];
        if base_suffix
            .iter()
            .zip(curr_prefix.iter())
            .all(|(b, c)| lines_similar(b, c))
        {
            return Some(&curr[k..]);
        }
    }

    if baseline.len() >= 2 {
        let last = &baseline[baseline.len() - 1];
        let prev = &baseline[baseline.len() - 2];
        for j in (1..curr.len()).rev() {
            if lines_similar(last, &curr[j]) && lines_similar(prev, &curr[j - 1]) {
                return Some(&curr[j + 1..]);
            }
        }
    }

    None
}

/// Result emitted by [`ChatTracker::update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatUpdate {
    pub messages: Vec<ChatMessage>,
    pub new_count: usize,
}

/// Sequence-aligned incremental tracker for the bottom-left chat box (retains latest 2 lines).
#[derive(Debug, Clone, Default)]
pub struct ChatTracker {
    initialized: bool,
    baseline_lines: Vec<String>,
    stale_baseline: Vec<String>,
    pending_snapshot: Option<Vec<String>>,
    pending_confirm: bool,
    empty_streak: u32,
    history: VecDeque<ChatMessage>,
    next_id: u64,
}

impl ChatTracker {
    pub fn update(&mut self, detected_lines: Vec<String>) -> ChatUpdate {
        if detected_lines.is_empty() {
            self.pending_snapshot = None;
            self.pending_confirm = false;
            self.empty_streak = self.empty_streak.saturating_add(1);
            if self.initialized && self.empty_streak >= 2 && !self.baseline_lines.is_empty() {
                self.stale_baseline = std::mem::take(&mut self.baseline_lines);
            }
            return ChatUpdate {
                messages: self.history.iter().cloned().collect(),
                new_count: 0,
            };
        }

        self.empty_streak = 0;

        let is_stable = self
            .pending_snapshot
            .as_ref()
            .is_some_and(|prev| snapshots_similar(prev, &detected_lines));

        if !is_stable {
            self.pending_snapshot = Some(detected_lines);
            self.pending_confirm = true;
            return ChatUpdate {
                messages: self.history.iter().cloned().collect(),
                new_count: 0,
            };
        }

        // Confirmed stable across 2 consecutive frames
        self.pending_confirm = false;
        self.pending_snapshot = Some(detected_lines.clone());

        if !self.initialized {
            self.initialized = true;
            self.baseline_lines = detected_lines.clone();
            self.stale_baseline.clear();
            let start = detected_lines.len().saturating_sub(MAX_CHAT_HISTORY);
            for line in &detected_lines[start..] {
                self.push_history(line.clone());
            }
            return ChatUpdate {
                messages: self.history.iter().cloned().collect(),
                new_count: 0,
            };
        }

        let appended: &[String] = if !self.baseline_lines.is_empty() {
            extract_appended_lines(&self.baseline_lines, &detected_lines)
        } else if !self.stale_baseline.is_empty() {
            extract_appended_lines_strict_overlap(&self.stale_baseline, &detected_lines)
                .unwrap_or(detected_lines.as_slice())
        } else {
            detected_lines.as_slice()
        };
        let new_count = appended.len();
        for line in appended {
            self.push_history(line.clone());
        }
        self.baseline_lines = detected_lines;
        self.stale_baseline.clear();

        ChatUpdate {
            messages: self.history.iter().cloned().collect(),
            new_count,
        }
    }

    fn push_history(&mut self, text: String) {
        self.next_id += 1;
        let (sender, content) = split_chat_sender_content(&text);
        self.history.push_back(ChatMessage {
            id: self.next_id,
            sender,
            content,
            text,
        });
        while self.history.len() > MAX_CHAT_HISTORY {
            self.history.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.initialized = false;
        self.baseline_lines.clear();
        self.stale_baseline.clear();
        self.pending_snapshot = None;
        self.pending_confirm = false;
        self.empty_streak = 0;
        self.history.clear();
    }

    pub fn is_pending(&self) -> bool {
        self.pending_confirm
    }

    pub fn messages(&self) -> Vec<ChatMessage> {
        self.history.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &str, x_min: u32, y_min: u32, x_max: u32, y_max: u32) -> DetectedBlock {
        DetectedBlock {
            text: text.to_string(),
            score: 0.95,
            x_min,
            y_min,
            x_max,
            y_max,
        }
    }

    #[test]
    fn parses_single_line_fullwidth_and_halfwidth_colon() {
        let res1 = parse_megaphone_blocks(&[block("测试玩家A 玩家的消息：1", 100, 50, 420, 76)])
            .expect("should parse fullwidth colon");
        assert_eq!(res1.sender, "测试玩家A");
        assert_eq!(res1.content, "1");

        let res2 = parse_megaphone_blocks(&[block("测试玩家 玩家的消息: hello world", 100, 50, 460, 76)])
            .expect("should parse halfwidth colon");
        assert_eq!(res2.sender, "测试玩家");
        assert_eq!(res2.content, "hello world");
    }

    #[test]
    fn merges_split_inline_blocks_and_wrapped_second_line() {
        let blocks = vec![
            block("14441", 10, 150, 80, 190),
            block("测试玩家A", 150, 50, 260, 76),
            block("玩家的消息：收各种极品", 275, 50, 490, 76),
            block("装备带价密", 210, 84, 380, 110),
        ];
        let parsed = parse_megaphone_blocks(&blocks).expect("should parse multi-line megaphone");
        assert_eq!(parsed.sender, "测试玩家A");
        assert_eq!(parsed.content, "收各种极品装备带价密");
    }

    #[test]
    fn ignores_low_confidence_or_non_megaphone_text() {
        let blocks = vec![
            DetectedBlock {
                text: "测试玩家A 玩家的消息：1".to_string(),
                score: 0.2,
                x_min: 100,
                y_min: 50,
                x_max: 420,
                y_max: 76,
            },
            block("MISS", 300, 120, 350, 145),
        ];
        assert!(parse_megaphone_blocks(&blocks).is_none());
    }

    fn make_msg(sender: &str, content: &str) -> MegaphoneMessage {
        MegaphoneMessage {
            sender: sender.to_string(),
            content: content.to_string(),
            raw_text: format!("{sender} 玩家的消息：{content}"),
            confidence: 0.99,
        }
    }

    #[test]
    fn tracker_requires_multi_frame_consensus_and_alerts_once() {
        let mut tracker = MegaphoneTracker::new(2, 3);
        let msg = make_msg("测试玩家A", "2");

        // Single-frame glitch is ignored
        let u1 = tracker.update(Some(make_msg("测试玩家A", "2999")));
        assert!(u1.current.is_none());
        assert!(!u1.is_new_alert);

        // First real frame is buffered pending confirmation
        let u2 = tracker.update(Some(msg.clone()));
        assert!(u2.current.is_none());
        assert!(!u2.is_new_alert);

        // Second matching frame confirms & triggers alert once
        let u3 = tracker.update(Some(msg.clone()));
        assert_eq!(u3.current.as_ref(), Some(&msg));
        assert!(u3.is_new_alert);

        // Subsequent identical frame stays displayed without re-triggering
        let u4 = tracker.update(Some(msg));
        assert!(u4.current.is_some());
        assert!(!u4.is_new_alert);
    }

    #[test]
    fn tracker_tolerates_middle_corrupted_frame_in_window() {
        let mut tracker = MegaphoneTracker::new(2, 3);
        let msg = make_msg("测试玩家A", "5");

        assert!(tracker.update(Some(msg.clone())).current.is_none());
        assert!(tracker.update(Some(make_msg("测试玩家A", "155"))).current.is_none());
        let u3 = tracker.update(Some(msg.clone()));
        assert_eq!(u3.current, Some(msg));
        assert!(u3.is_new_alert);
    }

    #[test]
    fn tracker_clears_after_misses_and_re_alerts_on_next_banner() {
        let mut tracker = MegaphoneTracker::new(2, 3);
        let msg = make_msg("测试玩家A", "2");

        assert!(!tracker.update(Some(msg.clone())).is_new_alert);
        assert!(tracker.update(Some(msg.clone())).is_new_alert);
        assert!(tracker.update(None).current.is_some()); // miss 1
        assert!(tracker.update(None).current.is_some()); // miss 2
        assert!(tracker.update(None).current.is_none()); // miss 3 -> cleared

        assert!(!tracker.update(Some(msg.clone())).is_new_alert);
        assert!(tracker.update(Some(msg)).is_new_alert);
    }

    #[test]
    fn chat_tracker_sets_baseline_without_alert_and_keeps_latest_two() {
        let mut chat = ChatTracker::default();
        let initial = vec![
            "玩家A: 1".to_string(),
            "玩家B: 2".to_string(),
            "玩家C: 3".to_string(),
            "玩家D: 4".to_string(),
            "玩家E: 5".to_string(),
            "玩家F: 6".to_string(),
        ];

        // 1st frame only pends stability
        let u1 = chat.update(initial.clone());
        assert_eq!(u1.new_count, 0);
        assert!(u1.messages.is_empty());

        // 2nd frame confirms initial baseline without alerting
        let u2 = chat.update(initial);
        assert_eq!(u2.new_count, 0);
        assert_eq!(u2.messages.len(), 2);
        assert_eq!(u2.messages[0].text, "玩家E: 5");
        assert_eq!(u2.messages[1].text, "玩家F: 6");

        // Scroll in 1 new message (requires 2 stable frames)
        let scrolled = vec![
            "玩家B: 2".to_string(),
            "玩家C: 3".to_string(),
            "玩家D: 4".to_string(),
            "玩家E: 5".to_string(),
            "玩家F: 6".to_string(),
            "玩家G: 求组".to_string(),
        ];
        assert_eq!(chat.update(scrolled.clone()).new_count, 0);
        let u4 = chat.update(scrolled);
        assert_eq!(u4.new_count, 1);
        assert_eq!(u4.messages.len(), 2);
        assert_eq!(u4.messages[0].text, "玩家F: 6");
        assert_eq!(u4.messages[1].text, "玩家G: 求组");
    }

    #[test]
    fn chat_tracker_detects_repeated_line_and_ignores_single_frame_jitter() {
        let mut chat = ChatTracker::default();
        let base = vec![
            "玩家A: 求组".to_string(),
            "玩家B: 来了".to_string(),
            "玩家C: 145眼求组".to_string(),
            "玩家D: 收鱼卡".to_string(),
        ];
        chat.update(base.clone());
        chat.update(base);

        // Single-frame jitter from background silhouette -> ignored
        let glitch = vec![
            "玩家A: 求组".to_string(),
            "玩家B: 来了".to_string(),
            "玩家C: 145眼求组".to_string(),
            "误识别噪声".to_string(),
        ];
        assert_eq!(chat.update(glitch).new_count, 0);

        // Next frame returns to baseline -> still 0 new
        let stable_same = vec![
            "玩家A: 求组".to_string(),
            "玩家B: 来了".to_string(),
            "玩家C: 145眼求组".to_string(),
            "玩家D: 收鱼卡".to_string(),
        ];
        assert_eq!(chat.update(stable_same.clone()).new_count, 0);
        assert_eq!(chat.update(stable_same).new_count, 0);

        // Exact same text repeated as a brand-new message at bottom -> detected!
        let repeated = vec![
            "玩家B: 来了".to_string(),
            "玩家C: 145眼求组".to_string(),
            "玩家D: 收鱼卡".to_string(),
            "玩家D: 收鱼卡".to_string(),
        ];
        assert_eq!(chat.update(repeated.clone()).new_count, 0);
        let u = chat.update(repeated);
        assert_eq!(u.new_count, 1);
        assert_eq!(u.messages.last().unwrap().text, "玩家D: 收鱼卡");
    }

    #[test]
    fn chat_tracker_handles_middle_corruption_without_false_alarm() {
        let mut chat = ChatTracker::default();
        let base = vec![
            "玩家A: 今天人好多啊".to_string(),
            "玩家B: 是啊都在挂机吗".to_string(),
            "玩家C: 145眼求组转点".to_string(),
            "玩家D: 170+火奶求组".to_string(),
        ];
        chat.update(base.clone());
        chat.update(base);

        // Middle line corrupted while last 2 lines remain identical -> 0 new messages
        let occluded = vec![
            "玩家A: 今天人好多啊".to_string(),
            "玩家B: ???".to_string(),
            "玩家C: 145眼求组转点".to_string(),
            "玩家D: 170+火奶求组".to_string(),
        ];
        chat.update(occluded.clone());
        let u = chat.update(occluded);
        assert_eq!(u.new_count, 0);
    }

    #[test]
    fn splits_chat_sender_and_content_across_formats() {
        assert_eq!(
            split_chat_sender_content("玩家Alpha : 145眼求组"),
            (Some("玩家Alpha".to_string()), "145眼求组".to_string())
        );
        assert_eq!(
            split_chat_sender_content("玩家Beta：转点160左右，缺人"),
            (Some("玩家Beta".to_string()), "转点160左右，缺人".to_string())
        );
        assert_eq!(
            split_chat_sender_content("<任务狂人勋章> 玩家Gamma CH06 © : 300万收卡，地址: example.com"),
            (
                Some("玩家Gamma CH06".to_string()),
                "300万收卡，地址: example.com".to_string()
            )
        );
        assert_eq!(
            split_chat_sender_content("远征队攻略完成(1号)，共耗时：36分01秒"),
            (None, "远征队攻略完成(1号)，共耗时：36分01秒".to_string())
        );
        assert_eq!(
            split_chat_sender_content("系统公告内容没有冒号"),
            (None, "系统公告内容没有冒号".to_string())
        );
        assert_eq!(
            split_chat_sender_content("https://example.com/room"),
            (None, "https://example.com/room".to_string())
        );
    }

    #[test]
    fn tracker_pending_flags_track_confirmation_and_misses() {
        let mut mega = MegaphoneTracker::new(2, 2);
        let msg = make_msg("测试玩家A", "2");
        assert!(!mega.is_pending());

        mega.update(Some(msg.clone()));
        assert!(mega.is_pending());

        mega.update(Some(msg));
        assert!(!mega.is_pending());

        mega.update(None);
        assert!(mega.is_pending());

        mega.update(None);
        assert!(!mega.is_pending());

        let mut chat = ChatTracker::default();
        assert!(!chat.is_pending());
        chat.update(vec!["玩家A: hello".to_string()]);
        assert!(chat.is_pending());
        chat.update(vec!["玩家A: hello".to_string()]);
        assert!(!chat.is_pending());
    }

    #[test]
    fn parse_chat_lines_by_slots_never_merges_adjacent_users_and_joins_inline_pieces() {
        let slots = vec![
            ChatLineSlot { y_min: 10, y_max: 21 },
            ChatLineSlot { y_min: 40, y_max: 51 },
            ChatLineSlot { y_min: 70, y_max: 81 },
        ];
        let scale = 2.0;
        // Scaled slot centers: 31.0, 91.0, 151.0 (slot height 22px, 36px gap)
        let blocks = vec![
            block("玩家A :", 20, 18, 120, 44),
            block("145眼求组", 130, 19, 250, 43),
            block("玩家B : 长消息第一行", 20, 78, 300, 104),
            block("没有角色名的折行", 20, 138, 220, 164),
        ];

        let parsed = parse_chat_lines_by_slots(&blocks, &slots, scale);
        assert_eq!(
            parsed,
            vec![
                "玩家A : 145眼求组".to_string(),
                "玩家B : 长消息第一行".to_string(),
                "没有角色名的折行".to_string(),
            ]
        );
    }

    #[test]
    fn group_into_lines_keeps_tightly_stacked_rows_separate() {
        // Two 24px-tall expanded boxes with centers 19px apart (1.5x of 12px+1px pitch)
        let blocks = vec![
            block("玩家A: 1", 10, 10, 140, 34),
            block("玩家B: 2", 10, 29, 140, 53),
        ];
        let lines = parse_chat_lines(&blocks);
        assert_eq!(lines, vec!["玩家A: 1".to_string(), "玩家B: 2".to_string()]);
    }

    #[test]
    fn chat_tracker_clears_stale_baseline_after_empty_frames_without_wiping_history() {
        let mut chat = ChatTracker::default();
        let initial = vec!["玩家A: 145眼求组".to_string()];
        chat.update(initial.clone());
        let init_u = chat.update(initial.clone());
        assert_eq!(init_u.new_count, 0);
        assert_eq!(init_u.messages.len(), 1);

        // 2 empty frames clear stale baseline while keeping UI history visible
        let e1 = chat.update(Vec::new());
        assert_eq!(e1.messages.len(), 1);
        let e2 = chat.update(Vec::new());
        assert_eq!(e2.messages.len(), 1);

        // When white chat resumes with the same text, it counts as new
        assert_eq!(chat.update(initial.clone()).new_count, 0);
        let resumed = chat.update(initial);
        assert_eq!(resumed.new_count, 1);
        assert_eq!(resumed.messages.len(), 2);
    }

    #[test]
    fn chat_tracker_recovers_after_occlusion_without_re_alerting_old_lines() {
        let mut chat = ChatTracker::default();
        let lines = vec![
            "玩家A: 145眼求组".to_string(),
            "玩家B: 转点160左右".to_string(),
            "玩家C: 收鱼卡300万".to_string(),
            "玩家D: 170+火奶找队".to_string(),
        ];
        chat.update(lines.clone());
        let init = chat.update(lines.clone());
        assert_eq!(init.new_count, 0);
        assert_eq!(init.messages.len(), 2);

        // Chat box covered by map/inventory UI for 3 empty frames
        for _ in 0..3 {
            let empty = chat.update(Vec::new());
            assert_eq!(empty.new_count, 0);
        }

        // Uncovered with exact same 4 lines -> 0 new messages, no duplicate alert
        assert_eq!(chat.update(lines.clone()).new_count, 0);
        let restored = chat.update(lines);
        assert_eq!(restored.new_count, 0);
        assert_eq!(restored.messages[0].text, "玩家C: 收鱼卡300万");
        assert_eq!(restored.messages[1].text, "玩家D: 170+火奶找队");

        // Covered again, and 1 new line arrives while hidden
        for _ in 0..3 {
            chat.update(Vec::new());
        }
        let scrolled = vec![
            "玩家B: 转点160左右".to_string(),
            "玩家C: 收鱼卡300万".to_string(),
            "玩家D: 170+火奶找队".to_string(),
            "玩家E: 来了等等我".to_string(),
        ];
        assert_eq!(chat.update(scrolled.clone()).new_count, 0);
        let u = chat.update(scrolled);
        assert_eq!(u.new_count, 1);
        assert_eq!(u.messages.len(), 2);
        assert_eq!(u.messages[0].text, "玩家D: 170+火奶找队");
        assert_eq!(u.messages[1].text, "玩家E: 来了等等我");
    }
}
