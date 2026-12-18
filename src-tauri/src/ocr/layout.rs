//! OCR text block layout analysis and natural paragraph merging.
//!
//! Ported from Umi-OCR's `tbpu` (`line_preprocessing.py`, `gap_tree.py`, `paragraph_parse.py`,
//! MIT License, author: hiroi-sora) with hyphen-break handling tailored for translation.

const ANGLE_THRESHOLD_DEG: f64 = 3.0;
const PARA_ALIGN_TH: f64 = 1.2;

#[derive(Debug, Clone, Copy)]
pub struct BBox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl BBox {
    pub fn height(&self) -> f64 {
        (self.y1 - self.y0).max(1.0)
    }
}

#[derive(Debug, Clone)]
pub struct OcrTextBlock {
    pub text: String,
    /// Optional 4-point polygon `[top_left, top_right, bottom_right, bottom_left]` from RapidOCR.
    pub quad: Option<[[f64; 2]; 4]>,
    /// Axis-aligned bounding box `(x0, y0, x1, y1)` when polygon is unavailable (e.g. Windows OCR).
    pub bbox: Option<BBox>,
}

impl OcrTextBlock {
    pub fn from_quad(text: String, quad: [[f64; 2]; 4]) -> Self {
        Self {
            text,
            quad: Some(quad),
            bbox: None,
        }
    }

    pub fn from_bbox(text: String, x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self {
            text,
            quad: None,
            bbox: Some(BBox { x0, y0, x1, y1 }),
        }
    }
}

#[derive(Debug, Clone)]
struct NormBlock {
    bbox: BBox,
    text: String,
    end: &'static str,
}

fn dist(p1: [f64; 2], p2: [f64; 2]) -> f64 {
    ((p2[0] - p1[0]).powi(2) + (p2[1] - p1[1]).powi(2)).sqrt()
}

fn calculate_quad_angle(quad: &[[f64; 2]; 4], threshold_rad: f64) -> f64 {
    let w = dist(quad[0], quad[1]);
    let h = dist(quad[1], quad[2]);
    let mut angle = if w < h {
        (quad[2][1] - quad[1][1]).atan2(quad[2][0] - quad[1][0])
    } else {
        (quad[1][1] - quad[0][1]).atan2(quad[1][0] - quad[0][0])
    };
    let half_pi = std::f64::consts::FRAC_PI_2;
    let pi = std::f64::consts::PI;
    if angle < -half_pi + threshold_rad {
        angle += pi;
    } else if angle >= half_pi + threshold_rad {
        angle -= pi;
    }
    angle
}

fn estimate_rotation(blocks: &[OcrTextBlock], threshold_rad: f64) -> f64 {
    let mut angles: Vec<f64> = blocks
        .iter()
        .filter_map(|b| b.quad.as_ref().map(|q| calculate_quad_angle(q, threshold_rad)))
        .collect();
    if angles.is_empty() {
        return 0.0;
    }
    angles.sort_by(|a, b| a.total_cmp(b));
    let mid = angles.len() / 2;
    if angles.len() % 2 == 1 {
        angles[mid]
    } else {
        (angles[mid - 1] + angles[mid]) * 0.5
    }
}

fn preprocess_blocks(raw: &[OcrTextBlock]) -> Vec<NormBlock> {
    let filtered: Vec<&OcrTextBlock> = raw
        .iter()
        .filter(|b| !b.text.trim().is_empty())
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }

    let threshold_rad = ANGLE_THRESHOLD_DEG.to_radians();
    let owned_filtered: Vec<OcrTextBlock> = filtered.iter().map(|b| (*b).clone()).collect();
    let rotation_rad = estimate_rotation(&owned_filtered, threshold_rad);
    let need_rotate = rotation_rad.abs() > threshold_rad;
    let cos_a = (-rotation_rad).cos();
    let sin_a = (-rotation_rad).sin();

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut out = Vec::with_capacity(filtered.len());

    for tb in filtered {
        let bbox = if let Some(q) = tb.quad {
            if need_rotate {
                let mut x0 = f64::INFINITY;
                let mut y0 = f64::INFINITY;
                let mut x1 = f64::NEG_INFINITY;
                let mut y1 = f64::NEG_INFINITY;
                for [x, y] in q {
                    let rx = cos_a * x - sin_a * y;
                    let ry = sin_a * x + cos_a * y;
                    x0 = x0.min(rx);
                    y0 = y0.min(ry);
                    x1 = x1.max(rx);
                    y1 = y1.max(ry);
                }
                BBox { x0, y0, x1, y1 }
            } else {
                let x0 = q.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
                let y0 = q.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
                let x1 = q.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
                let y1 = q.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
                BBox { x0, y0, x1, y1 }
            }
        } else if let Some(b) = tb.bbox {
            b
        } else {
            BBox {
                x0: 0.0,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
            }
        };

        min_x = min_x.min(bbox.x0);
        min_y = min_y.min(bbox.y0);
        out.push(NormBlock {
            bbox,
            text: tb.text.trim().to_string(),
            end: "\n",
        });
    }

    if need_rotate && (min_x < 0.0 || min_y < 0.0) {
        for nb in &mut out {
            nb.bbox.x0 -= min_x;
            nb.bbox.x1 -= min_x;
            nb.bbox.y0 -= min_y;
            nb.bbox.y1 -= min_y;
        }
    }

    out.sort_by(|a, b| a.bbox.y0.total_cmp(&b.bbox.y0));
    out
}

// =========================================================================
// GapTree multi-column layout sort (ported from Umi-OCR gap_tree.py)
// =========================================================================

#[derive(Debug, Clone)]
struct LayoutNode {
    x_left: f64,
    x_right: f64,
    r_top: i32,
    r_bottom: i32,
    unit_indices: Vec<usize>,
    children: Vec<usize>,
}

fn update_gaps(
    gaps1: &[(f64, f64, usize)],
    gaps2: &[(f64, f64, usize)],
) -> (Vec<(f64, f64, usize)>, Vec<(f64, f64, usize)>) {
    let mut flags1 = vec![true; gaps1.len()];
    let mut flags2 = vec![true; gaps2.len()];
    let mut new_gaps1 = Vec::new();

    for (i1, &(l1, r1, start1)) in gaps1.iter().enumerate() {
        for (i2, &(l2, r2, _)) in gaps2.iter().enumerate() {
            let inter_l = l1.max(l2);
            let inter_r = r1.min(r2);
            if inter_l <= inter_r {
                new_gaps1.push((inter_l, inter_r, start1));
                flags1[i1] = false;
                flags2[i2] = false;
            }
        }
    }

    for (i2, &f2) in flags2.iter().enumerate() {
        if f2 {
            new_gaps1.push(gaps2[i2]);
        }
    }
    let mut del_gaps1 = Vec::new();
    for (i1, &f1) in flags1.iter().enumerate() {
        if f1 {
            del_gaps1.push(gaps1[i1]);
        }
    }
    (new_gaps1, del_gaps1)
}

/// Partition normalized blocks into reading-order column/region groups via GapTree.
fn gap_tree_partition(blocks: &[NormBlock]) -> Vec<Vec<usize>> {
    if blocks.len() <= 1 {
        return if blocks.is_empty() {
            Vec::new()
        } else {
            vec![vec![0]]
        };
    }

    let mut page_l = f64::INFINITY;
    let mut page_r = f64::NEG_INFINITY;
    for b in blocks {
        page_l = page_l.min(b.bbox.x0);
        page_r = page_r.max(b.bbox.x1);
    }
    page_l -= 1.0;
    page_r += 1.0;

    // 1. Group horizontally overlapping lines into rows & collect vertical cuts
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut completed_cuts: Vec<(f64, f64, usize, usize)> = Vec::new();
    let mut gaps: Vec<(f64, f64, usize)> = Vec::new();

    let mut unit_index = 0usize;
    let mut row_index = 0usize;
    while unit_index < blocks.len() {
        let u_bottom = blocks[unit_index].bbox.y1;
        let mut row = vec![unit_index];
        for i in (unit_index + 1)..blocks.len() {
            if blocks[i].bbox.y0 > u_bottom {
                break;
            }
            row.push(i);
            unit_index = i;
        }

        row.sort_by(|&a, &b| {
            blocks[a]
                .bbox
                .x0
                .total_cmp(&blocks[b].bbox.x0)
                .then_with(|| blocks[a].bbox.x1.total_cmp(&blocks[b].bbox.x1))
        });

        let mut row_gaps = Vec::new();
        let mut search_start = page_l;
        for &idx in &row {
            let l = blocks[idx].bbox.x0;
            let r = blocks[idx].bbox.x1;
            if l > search_start {
                row_gaps.push((search_start, l, row_index));
            }
            if r > search_start {
                search_start = r;
            }
        }
        row_gaps.push((search_start, page_r, row_index));

        let (next_gaps, del_gaps) = update_gaps(&gaps, &row_gaps);
        if row_index > 0 {
            let row_max = row_index - 1;
            for (gl, gr, start_row) in del_gaps {
                completed_cuts.push((gl, gr, start_row, row_max));
            }
        }
        gaps = next_gaps;
        rows.push(row);
        unit_index += 1;
        row_index += 1;
    }

    if !rows.is_empty() {
        let row_max = rows.len() - 1;
        for (gl, gr, start_row) in gaps {
            completed_cuts.push((gl, gr, start_row, row_max));
        }
    }
    completed_cuts.sort_by(|a, b| a.0.total_cmp(&b.0));

    if completed_cuts.is_empty() {
        return vec![(0..blocks.len()).collect()];
    }

    // 2. Build layout tree
    let mut rows_gaps: Vec<Vec<(f64, f64)>> = vec![Vec::new(); rows.len()];
    for &(gl, gr, r_start, r_end) in &completed_cuts {
        for r_i in r_start..=r_end.min(rows.len().saturating_sub(1)) {
            rows_gaps[r_i].push((gl, gr));
        }
    }

    let root = LayoutNode {
        x_left: completed_cuts[0].0 - 1.0,
        x_right: completed_cuts.last().map(|c| c.1).unwrap_or(page_r) + 1.0,
        r_top: -1,
        r_bottom: -1,
        unit_indices: Vec::new(),
        children: Vec::new(),
    };
    let mut completed_nodes: Vec<LayoutNode> = vec![root];
    let mut now_nodes: Vec<LayoutNode> = Vec::new();

    let complete_node = |node: LayoutNode, completed: &mut Vec<LayoutNode>| {
        let node_r = node.x_right - 2.0;
        let mut max_r = -2i32;
        let mut best_parent = 0usize;
        let mut best_parent_x_right = f64::NEG_INFINITY;

        for (idx, com) in completed.iter().enumerate() {
            if node_r < com.x_left || node_r > com.x_right + 0.0001 {
                continue;
            }
            if com.r_bottom >= node.r_top {
                continue;
            }
            if com.r_bottom > max_r
                || (com.r_bottom == max_r && com.x_right > best_parent_x_right)
            {
                max_r = com.r_bottom;
                best_parent = idx;
                best_parent_x_right = com.x_right;
            }
        }

        let new_idx = completed.len();
        completed.push(node);
        completed[best_parent].children.push(new_idx);
    };

    for (r_i, row) in rows.iter().enumerate() {
        let row_gaps = &rows_gaps[r_i];
        if row_gaps.len() < 2 {
            continue;
        }

        let mut next_now = Vec::new();
        for mut node in now_nodes.drain(..) {
            let mut l_flag = false;
            let mut r_flag = false;
            let mut finished = false;
            for &(gl, gr) in row_gaps {
                if (gr - node.x_left).abs() < 1e-6 {
                    l_flag = true;
                }
                if (gl - node.x_right).abs() < 1e-6 {
                    r_flag = true;
                }
                if (gl > node.x_left && gl < node.x_right)
                    || (gr > node.x_left && gr < node.x_right)
                {
                    finished = true;
                    break;
                }
            }
            if !l_flag || !r_flag {
                finished = true;
            }
            if finished {
                complete_node(node, &mut completed_nodes);
            } else {
                node.r_bottom = r_i as i32;
                next_now.push(node);
            }
        }
        now_nodes = next_now;

        let mut u_i = 0usize;
        let mut g_i = 0usize;
        while u_i < row.len() && g_i + 1 < row_gaps.len() {
            let unit_idx = row[u_i];
            let x_l = row_gaps[g_i].1;
            let x_r = row_gaps[g_i + 1].0;
            if blocks[unit_idx].bbox.x0 + 0.0001 > x_r {
                g_i += 1;
                continue;
            }
            let mut added = false;
            for node in &mut now_nodes {
                if (node.x_left - x_l).abs() < 1e-6 && (node.x_right - x_r).abs() < 1e-6 {
                    node.unit_indices.push(unit_idx);
                    added = true;
                    break;
                }
            }
            if !added {
                now_nodes.push(LayoutNode {
                    x_left: x_l,
                    x_right: x_r,
                    r_top: r_i as i32,
                    r_bottom: r_i as i32,
                    unit_indices: vec![unit_idx],
                    children: Vec::new(),
                });
            }
            u_i += 1;
        }
    }

    for node in now_nodes {
        complete_node(node, &mut completed_nodes);
    }

    // Sort children left-to-right and units top-to-bottom
    let x_lefts: Vec<f64> = completed_nodes.iter().map(|n| n.x_left).collect();
    for node in &mut completed_nodes {
        node.children.sort_by(|&a, &b| x_lefts[a].total_cmp(&x_lefts[b]));
        node.unit_indices
            .sort_by(|&a, &b| blocks[a].bbox.y0.total_cmp(&blocks[b].bbox.y0));
    }

    // Preorder traversal to extract reading-order regions
    let mut stack = vec![0usize];
    let mut groups = Vec::new();
    while let Some(idx) = stack.pop() {
        let node = &completed_nodes[idx];
        if !node.unit_indices.is_empty() {
            groups.push(node.unit_indices.clone());
        }
        for &child in node.children.iter().rev() {
            stack.push(child);
        }
    }
    groups
}

// =========================================================================
// Natural paragraph merging (ported from Umi-OCR paragraph_parse.py)
// =========================================================================

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x3040..=0x30FF
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
            | 0xAC00..=0xD7AF
            | 0x3000..=0x303F
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
    )
}

fn is_punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '，' | '。'
                | '！'
                | '？'
                | '；'
                | '：'
                | '、'
                | '）'
                | '】'
                | '》'
                | '”'
                | '’'
                | '…'
                | '—'
                | '」'
                | '』'
        )
}

fn word_separator(last: char, next: char) -> &'static str {
    if is_cjk(last) && is_cjk(next) {
        return "";
    }
    if last == '-' {
        return "";
    }
    if is_punct(next) {
        return "";
    }
    " "
}

fn should_strip_hyphen(prev_text: &str, next_text: &str) -> bool {
    if !prev_text.ends_with('-') {
        return false;
    }
    let prev_char = prev_text[..prev_text.len() - 1].chars().next_back();
    let next_char = next_text.chars().next();
    matches!(prev_char, Some(p) if p.is_ascii_alphabetic())
        && matches!(next_char, Some(n) if n.is_ascii_lowercase())
}

fn parse_paragraphs_in_group(group: &[usize], blocks: &mut [NormBlock]) -> Vec<usize> {
    if group.is_empty() {
        return Vec::new();
    }
    let mut ordered = group.to_vec();
    ordered.sort_by(|&a, &b| blocks[a].bbox.y0.total_cmp(&blocks[b].bbox.y0));

    let first = blocks[ordered[0]].bbox;
    let mut para_l = first.x0;
    let mut para_r = first.x1;
    let mut para_bottom = first.y1;
    let mut para_line_h = first.height();
    let mut para_line_s: Option<f64> = None;

    let mut now_para: Vec<usize> = vec![ordered[0]];
    let mut paras: Vec<Vec<usize>> = Vec::new();
    let mut paras_line_space: Vec<Option<f64>> = Vec::new();

    for &idx in &ordered[1..] {
        let b = blocks[idx].bbox;
        let h = b.height();
        let ls = b.y0 - para_bottom;

        let same_para = (para_l - b.x0).abs() <= para_line_h * PARA_ALIGN_TH
            && (para_r - b.x1).abs() <= para_line_h * PARA_ALIGN_TH
            && para_line_s
                .map(|s| ls < s + para_line_h * 0.5)
                .unwrap_or(true);

        if same_para {
            para_l = (para_l + b.x0) * 0.5;
            para_r = (para_r + b.x1) * 0.5;
            para_line_h = (para_line_h + h) * 0.5;
            para_line_s = Some(match para_line_s {
                Some(s) => (s + ls) * 0.5,
                None => ls,
            });
            now_para.push(idx);
        } else {
            paras.push(now_para);
            paras_line_space.push(para_line_s);
            now_para = vec![idx];
            para_l = b.x0;
            para_r = b.x1;
            para_line_h = h;
            para_line_s = None;
        }
        para_bottom = b.y1;
    }
    paras.push(now_para);
    paras_line_space.push(para_line_s);

    // Attach 1-line paragraphs to adjacent paragraphs as first/last line when geometry matches
    for i1 in (0..paras.len()).rev() {
        if paras[i1].len() != 1 {
            continue;
        }
        let unit_idx = paras[i1][0];
        let b = blocks[unit_idx].bbox;
        let mut up_flag = false;
        let mut down_flag = false;
        let mut up_gap = f64::INFINITY;
        let mut down_gap = f64::INFINITY;

        if i1 > 0 {
            let up_idx = *paras[i1 - 1].last().unwrap();
            let up = blocks[up_idx].bbox;
            let up_h = up.height();
            up_gap = b.y0 - up.y1;
            up_flag = (up.x0 - b.x0).abs() <= up_h * PARA_ALIGN_TH
                && b.x1 <= up.x1 + up_h * PARA_ALIGN_TH;
            if let Some(s) = paras_line_space[i1 - 1] {
                if up_gap > s + up_h * 0.5 {
                    up_flag = false;
                }
            }
        }

        if i1 + 1 < paras.len() {
            let down_idx = paras[i1 + 1][0];
            let down = blocks[down_idx].bbox;
            let down_h = down.height();
            down_gap = down.y0 - b.y1;
            if b.x0 >= down.x0 - down_h * PARA_ALIGN_TH
                && b.x0 <= down.x0 + down_h * (1.0 + PARA_ALIGN_TH)
            {
                if paras[i1 + 1].len() > 1 {
                    down_flag = (down.x1 - b.x1).abs() <= down_h * PARA_ALIGN_TH;
                } else {
                    down_flag = b.x1 > down.x1 - down_h * PARA_ALIGN_TH;
                }
            }
            if let Some(s) = paras_line_space[i1 + 1] {
                if down_gap > s + down_h * 0.5 {
                    down_flag = false;
                }
            }
        }

        if up_flag && down_flag {
            if up_gap < down_gap {
                paras[i1 - 1].push(unit_idx);
            } else {
                paras[i1 + 1].insert(0, unit_idx);
            }
            paras.remove(i1);
            paras_line_space.remove(i1);
        } else if up_flag {
            paras[i1 - 1].push(unit_idx);
            paras.remove(i1);
            paras_line_space.remove(i1);
        } else if down_flag {
            paras[i1 + 1].insert(0, unit_idx);
            paras.remove(i1);
            paras_line_space.remove(i1);
        }
    }

    let mut result = Vec::with_capacity(ordered.len());
    for para in paras {
        for i in 0..para.len() {
            let cur = para[i];
            if i + 1 < para.len() {
                let nxt = para[i + 1];
                let last_c = blocks[cur].text.chars().next_back();
                let first_c = blocks[nxt].text.chars().next();
                blocks[cur].end = match (last_c, first_c) {
                    (Some(c1), Some(c2)) => word_separator(c1, c2),
                    _ => " ",
                };
            } else {
                blocks[cur].end = "\n";
            }
            result.push(cur);
        }
    }
    result
}

/// Runs Umi-OCR's Multi-Column + Natural Paragraph layout algorithm on OCR text blocks
/// and returns clean, reading-order text ready for translation or copying.
pub fn merge_text_blocks(raw_blocks: &[OcrTextBlock]) -> String {
    let mut blocks = preprocess_blocks(raw_blocks);
    if blocks.is_empty() {
        return String::new();
    }
    if blocks.len() == 1 {
        return blocks[0].text.clone();
    }

    let groups = gap_tree_partition(&blocks);
    let mut final_order = Vec::with_capacity(blocks.len());
    for group in groups {
        let parsed = parse_paragraphs_in_group(&group, &mut blocks);
        final_order.extend(parsed);
    }

    let mut out = String::new();
    for (pos, &idx) in final_order.iter().enumerate() {
        let text = blocks[idx].text.as_str();
        let end = blocks[idx].end;
        let next_text = final_order
            .get(pos + 1)
            .map(|&ni| blocks[ni].text.as_str());

        if let Some(nxt) = next_text {
            if should_strip_hyphen(text, nxt) {
                out.push_str(&text[..text.len() - 1]);
                continue;
            }
        }

        out.push_str(text);
        if pos + 1 < final_order.len() {
            out.push_str(end);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_english_paragraph_and_hyphen_breaks() {
        let blocks = vec![
            OcrTextBlock::from_bbox("This is a long sen-".into(), 10.0, 10.0, 310.0, 30.0),
            OcrTextBlock::from_bbox("tence that wraps across".into(), 10.0, 36.0, 310.0, 56.0),
            OcrTextBlock::from_bbox("multiple lines.".into(), 10.0, 62.0, 140.0, 82.0),
        ];
        let merged = merge_text_blocks(&blocks);
        assert_eq!(merged, "This is a long sentence that wraps across multiple lines.");
    }

    #[test]
    fn merges_cjk_paragraph_without_spaces() {
        let blocks = vec![
            OcrTextBlock::from_bbox("这是一段需要合并的".into(), 20.0, 10.0, 220.0, 30.0),
            OcrTextBlock::from_bbox("中文自然段测试文本，".into(), 20.0, 36.0, 220.0, 56.0),
            OcrTextBlock::from_bbox("结尾在这里。".into(), 20.0, 62.0, 130.0, 82.0),
        ];
        let merged = merge_text_blocks(&blocks);
        assert_eq!(merged, "这是一段需要合并的中文自然段测试文本，结尾在这里。");
    }

    #[test]
    fn sorts_two_column_academic_layout() {
        let blocks = vec![
            OcrTextBlock::from_bbox("Left line 1".into(), 10.0, 10.0, 200.0, 30.0),
            OcrTextBlock::from_bbox("Right line 1".into(), 260.0, 10.0, 450.0, 30.0),
            OcrTextBlock::from_bbox("Left line 2".into(), 10.0, 36.0, 200.0, 56.0),
            OcrTextBlock::from_bbox("Right line 2".into(), 260.0, 36.0, 450.0, 56.0),
        ];
        let merged = merge_text_blocks(&blocks);
        assert_eq!(merged, "Left line 1 Left line 2\nRight line 1 Right line 2");
    }

    #[test]
    fn empty_input_merges_to_empty_string() {
        assert_eq!(merge_text_blocks(&[]), "");
    }

    #[test]
    fn single_block_returns_its_text() {
        let blocks = vec![OcrTextBlock::from_bbox(
            "Hello world".into(),
            10.0,
            10.0,
            200.0,
            30.0,
        )];
        assert_eq!(merge_text_blocks(&blocks), "Hello world");
    }
}
