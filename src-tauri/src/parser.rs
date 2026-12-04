use std::collections::VecDeque;

use crate::models::MegaphoneMessage;

const ANCHOR_MARKER: &str = "玩家的消息";
const MIN_BLOCK_SCORE: f32 = 0.45;
const MAX_CONTINUATION_LINES: usize = 2;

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
            let line_cy: f32 =
                last_group.iter().map(|b| b.y_center()).sum::<f32>() / last_group.len() as f32;
            let line_h: f32 =
                last_group.iter().map(|b| b.height()).sum::<f32>() / last_group.len() as f32;
            let tol = 0.65 * b_h.min(line_h).max(10.0);
            if (b_cy - line_cy).abs() <= tol {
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

    pub fn current(&self) -> Option<&MegaphoneMessage> {
        self.confirmed.as_ref()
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
}
