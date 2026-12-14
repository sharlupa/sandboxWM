/// BSP/Dwindle tiling tree for sandboxWM.
///
/// Every node is either:
///   - Leaf(Window)  – an actual window taking up a rectangle
///   - Split         – an invisible container with two children and a split direction
///
/// When a new window is opened it splits the currently focused window's cell in half.
/// The split direction is chosen by the aspect ratio of the cell (wider → horizontal, taller → vertical).
use smithay::{
    desktop::Window,
    utils::{Logical, Rectangle},
};

/// Split direction for a container node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SplitDir {
    /// Side-by-side: left | right
    H,
    /// Stacked: top / bottom
    V,
}

/// A node in the BSP tile tree.
#[derive(Clone, Debug)]
pub enum TileNode {
    Leaf(Window),
    Split {
        dir: SplitDir,
        /// Fraction of the area that goes to `left` (0.0 – 1.0).
        ratio: f64,
        left: Box<TileNode>,
        right: Box<TileNode>,
    },
}

impl TileNode {
    /// Assign subtrees to outputs before splitting within an output. A tile
    /// never straddles a monitor boundary, including mixed-DPI layouts.
    pub fn collect_output_rects(
        &self,
        areas: &[Rectangle<i32, Logical>],
        gap: i32,
        out: &mut Vec<(Window, Rectangle<i32, Logical>)>,
    ) {
        if areas.is_empty() {
            return;
        }
        if areas.len() == 1 {
            self.collect_rects(areas[0], gap, out);
            return;
        }
        match self {
            Self::Leaf(window) => out.push((window.clone(), shrink(areas[0], gap))),
            Self::Split { left, right, .. } => {
                let split = (areas.len() * left.count() / self.count()).clamp(1, areas.len() - 1);
                left.collect_output_rects(&areas[..split], gap, out);
                right.collect_output_rects(&areas[split..], gap, out);
            }
        }
    }

    pub fn resize_on_outputs(
        &mut self,
        target: &Window,
        delta: (f64, f64),
        edges: (bool, bool),
        areas: &[Rectangle<i32, Logical>],
    ) -> bool {
        if areas.is_empty() {
            return false;
        }
        if areas.len() == 1 {
            return self.resize_target(target, delta.0, delta.1, edges.0, edges.1, areas[0]);
        }
        let count = self.count();
        if let Self::Split { left, right, .. } = self {
            let split = (areas.len() * left.count() / count).clamp(1, areas.len() - 1);
            if left.contains(target) {
                left.resize_on_outputs(target, delta, edges, &areas[..split])
            } else {
                right.resize_on_outputs(target, delta, edges, &areas[split..])
            }
        } else {
            false
        }
    }
    // ── Queries ─────────────────────────────────────────────────────────────

    /// Does this subtree contain `w`?
    pub fn contains(&self, w: &Window) -> bool {
        match self {
            TileNode::Leaf(window) => window == w,
            TileNode::Split { left, right, .. } => left.contains(w) || right.contains(w),
        }
    }

    /// Collect all windows in depth-first order.
    pub fn windows(&self) -> Vec<Window> {
        match self {
            TileNode::Leaf(w) => vec![w.clone()],
            TileNode::Split { left, right, .. } => {
                let mut v = left.windows();
                v.extend(right.windows());
                v
            }
        }
    }

    /// Count leaf nodes.
    pub fn count(&self) -> usize {
        match self {
            TileNode::Leaf(_) => 1,
            TileNode::Split { left, right, .. } => left.count() + right.count(),
        }
    }

    /// Get the allocated area (before gaps) for `target`.
    pub fn area_for(
        &self,
        target: &Window,
        total: Rectangle<i32, Logical>,
    ) -> Option<Rectangle<i32, Logical>> {
        match self {
            TileNode::Leaf(w) => {
                if w == target {
                    Some(total)
                } else {
                    None
                }
            }
            TileNode::Split {
                dir,
                ratio,
                left,
                right,
            } => {
                let (a, b) = split_rect(total, *dir, *ratio);
                left.area_for(target, a)
                    .or_else(|| right.area_for(target, b))
            }
        }
    }

    /// Walk the tree and collect `(window, final_rect)` with `gaps_in` applied to every leaf.
    pub fn collect_rects(
        &self,
        total: Rectangle<i32, Logical>,
        gaps_in: i32,
        out: &mut Vec<(Window, Rectangle<i32, Logical>)>,
    ) {
        match self {
            TileNode::Leaf(w) => {
                out.push((w.clone(), shrink(total, gaps_in)));
            }
            TileNode::Split {
                dir,
                ratio,
                left,
                right,
            } => {
                let (a, b) = split_rect(total, *dir, *ratio);
                left.collect_rects(a, gaps_in, out);
                right.collect_rects(b, gaps_in, out);
            }
        }
    }

    /// Returns `Some((needs_h, needs_v, changed))` where booleans indicate if horizontal/vertical drag
    /// hasn't been consumed yet and whether any split ratio actually changed.
    pub fn resize_target(
        &mut self,
        target: &Window,
        dx: f64,
        dy: f64,
        drag_left: bool,
        drag_top: bool,
        area: Rectangle<i32, Logical>,
    ) -> bool {
        self.resize_target_impl(target, dx, dy, drag_left, drag_top, area)
            .is_some_and(|(_, _, changed)| changed)
    }

    fn resize_target_impl(
        &mut self,
        target: &Window,
        dx: f64,
        dy: f64,
        drag_left: bool,
        drag_top: bool,
        area: Rectangle<i32, Logical>,
    ) -> Option<(bool, bool, bool)> {
        match self {
            TileNode::Leaf(w) => (w == target).then_some((true, true, false)),
            TileNode::Split {
                dir,
                ratio,
                left,
                right,
            } => {
                let (a, b) = split_rect(area, *dir, *ratio);
                let aw = area.size.w.max(1) as f64;
                let ah = area.size.h.max(1) as f64;

                if let Some((mut needs_h, mut needs_v, mut changed)) =
                    left.resize_target_impl(target, dx, dy, drag_left, drag_top, a)
                {
                    if *dir == SplitDir::H && needs_h && !drag_left {
                        let next = (*ratio + dx / aw).clamp(0.05, 0.95);
                        if (next - *ratio).abs() > 1e-6 && next.is_finite() {
                            *ratio = next;
                            changed = true;
                        }
                        needs_h = false;
                    } else if *dir == SplitDir::V && needs_v && !drag_top {
                        let next = (*ratio + dy / ah).clamp(0.05, 0.95);
                        if (next - *ratio).abs() > 1e-6 && next.is_finite() {
                            *ratio = next;
                            changed = true;
                        }
                        needs_v = false;
                    }
                    return Some((needs_h, needs_v, changed));
                }

                if let Some((mut needs_h, mut needs_v, mut changed)) =
                    right.resize_target_impl(target, dx, dy, drag_left, drag_top, b)
                {
                    if *dir == SplitDir::H && needs_h && drag_left {
                        let next = (*ratio + dx / aw).clamp(0.05, 0.95);
                        if (next - *ratio).abs() > 1e-6 && next.is_finite() {
                            *ratio = next;
                            changed = true;
                        }
                        needs_h = false;
                    } else if *dir == SplitDir::V && needs_v && drag_top {
                        let next = (*ratio + dy / ah).clamp(0.05, 0.95);
                        if (next - *ratio).abs() > 1e-6 && next.is_finite() {
                            *ratio = next;
                            changed = true;
                        }
                        needs_v = false;
                    }
                    return Some((needs_h, needs_v, changed));
                }

                None
            }
        }
    }

    pub fn swap(&mut self, a: &Window, b: &Window) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.swap_walk(a, b);
        true
    }

    fn swap_walk(&mut self, a: &Window, b: &Window) {
        match self {
            TileNode::Leaf(w) => {
                if w == a {
                    *w = b.clone();
                } else if w == b {
                    *w = a.clone();
                }
            }
            TileNode::Split { left, right, .. } => {
                left.swap_walk(a, b);
                right.swap_walk(a, b);
            }
        }
    }

    /// Toggles the split direction of the parent container holding `target`.
    pub fn toggle_split(&mut self, target: &Window) -> bool {
        match self {
            TileNode::Leaf(_) => false,
            TileNode::Split {
                dir, left, right, ..
            } => {
                let direct_child = matches!(&**left, TileNode::Leaf(w) if w == target)
                    || matches!(&**right, TileNode::Leaf(w) if w == target);
                if direct_child {
                    *dir = match *dir {
                        SplitDir::H => SplitDir::V,
                        SplitDir::V => SplitDir::H,
                    };
                    return true;
                }
                if left.contains(target) {
                    left.toggle_split(target)
                } else if right.contains(target) {
                    right.toggle_split(target)
                } else {
                    false
                }
            }
        }
    }

    pub fn equalize(&mut self) {
        if let TileNode::Split {
            ratio, left, right, ..
        } = self
        {
            let lc = left.count() as f64;
            let rc = right.count() as f64;
            *ratio = (lc / (lc + rc).max(1.0)).clamp(0.1, 0.9);
            left.equalize();
            right.equalize();
        }
    }

    // ── Mutations ────────────────────────────────────────────────────────────

    pub fn insert_with_ratio(
        self,
        focused: &Window,
        new_win: Window,
        total: Rectangle<i32, Logical>,
        default_ratio: f64,
    ) -> TileNode {
        let ratio = default_ratio.clamp(0.1, 0.9);
        match self {
            TileNode::Leaf(w) => {
                if &w == focused {
                    let dir = if total.size.w >= total.size.h {
                        SplitDir::H
                    } else {
                        SplitDir::V
                    };
                    TileNode::Split {
                        dir,
                        ratio,
                        left: Box::new(TileNode::Leaf(w)),
                        right: Box::new(TileNode::Leaf(new_win)),
                    }
                } else {
                    TileNode::Leaf(w)
                }
            }
            TileNode::Split {
                dir,
                ratio: cur_ratio,
                left,
                right,
            } => {
                let (a, b) = split_rect(total, dir, cur_ratio);
                if left.contains(focused) {
                    TileNode::Split {
                        dir,
                        ratio: cur_ratio,
                        left: Box::new(left.insert_with_ratio(focused, new_win, a, ratio)),
                        right,
                    }
                } else if right.contains(focused) {
                    TileNode::Split {
                        dir,
                        ratio: cur_ratio,
                        left,
                        right: Box::new(right.insert_with_ratio(focused, new_win, b, ratio)),
                    }
                } else {
                    TileNode::Split {
                        dir,
                        ratio: cur_ratio,
                        left,
                        right: Box::new(right.append(new_win, b)),
                    }
                }
            }
        }
    }

    /// Insert `new_win` next to `focused` using the Dwindle algorithm.
    pub fn insert(
        self,
        focused: &Window,
        new_win: Window,
        total: Rectangle<i32, Logical>,
    ) -> TileNode {
        self.insert_with_ratio(focused, new_win, total, 0.5)
    }

    /// Append `new_win` to the rightmost leaf (fallback when focused is unknown).
    pub fn append(self, new_win: Window, total: Rectangle<i32, Logical>) -> TileNode {
        match self {
            TileNode::Leaf(w) => {
                let dir = if total.size.w >= total.size.h {
                    SplitDir::H
                } else {
                    SplitDir::V
                };
                TileNode::Split {
                    dir,
                    ratio: 0.5,
                    left: Box::new(TileNode::Leaf(w)),
                    right: Box::new(TileNode::Leaf(new_win)),
                }
            }
            TileNode::Split {
                dir,
                ratio,
                left,
                right,
            } => {
                let (_, b) = split_rect(total, dir, ratio);
                TileNode::Split {
                    dir,
                    ratio,
                    left,
                    right: Box::new(right.append(new_win, b)),
                }
            }
        }
    }

    /// Remove `target`. Returns `None` if this node itself should be deleted.
    pub fn remove(self, target: &Window) -> Option<TileNode> {
        match self {
            TileNode::Leaf(w) => {
                if &w == target {
                    None
                } else {
                    Some(TileNode::Leaf(w))
                }
            }
            TileNode::Split {
                dir,
                ratio,
                left,
                right,
            } => {
                match (left.remove(target), right.remove(target)) {
                    (None, None) => None,
                    (Some(l), None) => Some(l), // collapse: right was removed
                    (None, Some(r)) => Some(r), // collapse: left was removed
                    (Some(l), Some(r)) => Some(TileNode::Split {
                        dir,
                        ratio,
                        left: Box::new(l),
                        right: Box::new(r),
                    }),
                }
            }
        }
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Divide `area` into two rectangles according to `dir` and `ratio`.
pub fn split_rect(
    area: Rectangle<i32, Logical>,
    dir: SplitDir,
    ratio: f64,
) -> (Rectangle<i32, Logical>, Rectangle<i32, Logical>) {
    match dir {
        SplitDir::H => {
            let w1 = ((area.size.w as f64 * ratio) as i32).max(1);
            let w2 = (area.size.w - w1).max(1);
            (
                Rectangle::new(area.loc, (w1, area.size.h).into()),
                Rectangle::new(
                    (area.loc.x + w1, area.loc.y).into(),
                    (w2, area.size.h).into(),
                ),
            )
        }
        SplitDir::V => {
            let h1 = ((area.size.h as f64 * ratio) as i32).max(1);
            let h2 = (area.size.h - h1).max(1);
            (
                Rectangle::new(area.loc, (area.size.w, h1).into()),
                Rectangle::new(
                    (area.loc.x, area.loc.y + h1).into(),
                    (area.size.w, h2).into(),
                ),
            )
        }
    }
}

/// Shrink `rect` by `gaps` on every side.
///
/// The result never grows past the cell: a minimum of 100 px used to make
/// windows in small cells (many windows on screen) overlap their neighbours.
pub fn shrink(rect: Rectangle<i32, Logical>, gaps: i32) -> Rectangle<i32, Logical> {
    let gx = gaps.min((rect.size.w - 1) / 2).max(0);
    let gy = gaps.min((rect.size.h - 1) / 2).max(0);
    Rectangle::new(
        (rect.loc.x + gx, rect.loc.y + gy).into(),
        ((rect.size.w - gx * 2).max(1), (rect.size.h - gy * 2).max(1)).into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_stays_inside_cell() {
        let cell = Rectangle::new((10, 20).into(), (60, 30).into());
        let r = shrink(cell, 4);
        assert_eq!(r, Rectangle::new((14, 24).into(), (52, 22).into()));
        // Ячейка меньше двойного отступа: окно всё равно внутри неё.
        let tiny = Rectangle::new((0, 0).into(), (5, 3).into());
        let r = shrink(tiny, 4);
        assert!(r.loc.x >= 0 && r.loc.x + r.size.w <= 5);
        assert!(r.loc.y >= 0 && r.loc.y + r.size.h <= 3);
        assert!(r.size.w >= 1 && r.size.h >= 1);
    }

    #[test]
    fn split_never_overflows() {
        let area = Rectangle::new((0, 0).into(), (101, 7).into());
        let (a, b) = split_rect(area, SplitDir::H, 0.5);
        assert_eq!(a.size.w + b.size.w, 101);
        assert_eq!(b.loc.x, a.loc.x + a.size.w);
    }

    #[test]
    fn tile_tree_swap_toggle_split_equalize_and_nan_guard() {
        use smithay::reexports::calloop::EventLoop;
        use smithay::reexports::wayland_server::Display;
        use std::io::{Read, Write};
        use std::os::unix::net::UnixStream;
        use std::sync::Arc;

        fn send_req(stream: &mut UnixStream, obj: u32, opcode: u16, args: &[u8]) {
            let len = (8 + args.len()) as u32;
            stream.write_all(&obj.to_ne_bytes()).unwrap();
            stream
                .write_all(&((len << 16) | opcode as u32).to_ne_bytes())
                .unwrap();
            stream.write_all(args).unwrap();
        }
        fn pump(
            display: &mut Display<crate::state::AppState>,
            state: &mut crate::state::AppState,
            stream: &mut UnixStream,
        ) -> Vec<(u32, u16, Vec<u8>)> {
            for _ in 0..3 {
                display.dispatch_clients(state).unwrap();
                display.flush_clients().unwrap();
            }
            let mut bytes = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => bytes.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => panic!("{e}"),
                }
            }
            let mut out = Vec::new();
            let mut at = 0;
            while at + 8 <= bytes.len() {
                let obj = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
                let hdr = u32::from_ne_bytes(bytes[at + 4..at + 8].try_into().unwrap());
                let len = (hdr >> 16) as usize;
                out.push((obj, hdr as u16, bytes[at + 8..at + len].to_vec()));
                at += len;
            }
            out
        }

        let mut display = Display::<crate::state::AppState>::new().unwrap();
        let event_loop = EventLoop::try_new().unwrap();
        let mut state =
            crate::state::AppState::new_for_backend(display.handle(), event_loop.handle(), false);
        let (mut stream, server) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        display
            .handle()
            .insert_client(server, Arc::new(crate::state::ClientState::default()))
            .unwrap();
        send_req(&mut stream, 1, 1, &2u32.to_ne_bytes());
        let events = pump(&mut display, &mut state, &mut stream);
        for (iface, new_id, ver) in [
            (&b"wl_compositor"[..], 3u32, 4u32),
            (&b"xdg_wm_base"[..], 4u32, 1u32),
        ] {
            let name = events
                .iter()
                .filter(|(obj, op, _)| *obj == 2 && *op == 0)
                .find_map(|(_, _, data)| {
                    let name = u32::from_ne_bytes(data[..4].try_into().unwrap());
                    let len = u32::from_ne_bytes(data[4..8].try_into().unwrap()) as usize;
                    (&data[8..8 + len - 1] == iface).then_some(name)
                })
                .unwrap();
            let mut args = Vec::from(name.to_ne_bytes());
            args.extend_from_slice(&((iface.len() + 1) as u32).to_ne_bytes());
            args.extend_from_slice(iface);
            args.push(0);
            while args.len() % 4 != 0 {
                args.push(0);
            }
            args.extend_from_slice(&ver.to_ne_bytes());
            args.extend_from_slice(&new_id.to_ne_bytes());
            send_req(&mut stream, 2, 0, &args);
        }
        pump(&mut display, &mut state, &mut stream);

        let mut make_win = |idx: u32| {
            let surf = 5 + idx * 3;
            let xdg = surf + 1;
            let top = surf + 2;
            send_req(&mut stream, 3, 0, &surf.to_ne_bytes());
            let mut args = Vec::from(xdg.to_ne_bytes());
            args.extend_from_slice(&surf.to_ne_bytes());
            send_req(&mut stream, 4, 2, &args);
            send_req(&mut stream, xdg, 1, &top.to_ne_bytes());
            send_req(&mut stream, surf, 6, &[]);
            pump(&mut display, &mut state, &mut stream);
            state.space.elements().last().cloned().unwrap()
        };

        let w1 = make_win(0);
        let w2 = make_win(1);
        let area = Rectangle::new((0, 0).into(), (1000, 500).into());
        let mut tree = TileNode::Leaf(w1.clone()).insert_with_ratio(&w1, w2.clone(), area, 0.7);
        assert!(matches!(tree, TileNode::Split { dir: SplitDir::H, ratio, .. } if (ratio - 0.7).abs() < 1e-9));

        assert!(tree.toggle_split(&w1));
        assert!(matches!(tree, TileNode::Split { dir: SplitDir::V, .. }));

        assert!(!tree.resize_target(&w1, f64::NAN, 0.0, false, false, area));
        tree.equalize();
        assert!(matches!(tree, TileNode::Split { ratio, .. } if (ratio - 0.5).abs() < 1e-9));

        assert!(tree.swap(&w1, &w2));
        assert_eq!(tree.windows(), vec![w2, w1]);
    }
}
