//! 版面分析用的坐标系：扶正（整页顺时针转 0、90、180、270 度）再拉直（去掉剩下的倾斜）以后的坐标。
//!
//! 版面里的上下左右、行列、先后都在这个坐标系里算；结果换回图上的坐标。

use crate::ocr::{Point, Quad};

/// 图上坐标和版面坐标之间的换算。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Frame {
    turn: u16,
    sin: f32,
    cos: f32,
    /// 图的大小（像素）。
    width: f32,
    height: f32,
}

impl Frame {
    /// `turn`：照图现在的样子，整页顺时针转这么多度（0、90、180、270）就正了；`skew`：转正以后还顺时针歪多少度。
    pub(crate) fn new(width: usize, height: usize, turn: u16, skew: f32) -> Self {
        let (sin, cos) = skew.to_radians().sin_cos();
        Self {
            turn: turn % 360,
            sin,
            cos,
            width: width as f32,
            height: height as f32,
        }
    }

    /// 图上的点 → 扶正以后那张图上的点（还没有拉直）。
    pub(crate) fn turned(&self, p: Point) -> Point {
        match self.turn {
            90 => Point::new(self.height - p.y, p.x),
            180 => Point::new(self.width - p.x, self.height - p.y),
            270 => Point::new(p.y, self.width - p.x),
            _ => p,
        }
    }

    /// [`Self::turned`] 反过来。
    fn unturned(&self, p: Point) -> Point {
        match self.turn {
            90 => Point::new(p.y, self.height - p.x),
            180 => Point::new(self.width - p.x, self.height - p.y),
            270 => Point::new(self.width - p.y, p.x),
            _ => p,
        }
    }

    /// 扶正以后的点 → 版面坐标（拉直）。
    pub(crate) fn straighten(&self, p: Point) -> Point {
        Point::new(
            p.x * self.cos + p.y * self.sin,
            p.y * self.cos - p.x * self.sin,
        )
    }

    /// 图上的点 → 版面坐标。
    pub(crate) fn to_layout(self, p: Point) -> Point {
        self.straighten(self.turned(p))
    }

    /// 版面坐标 → 图上的点。
    pub(crate) fn to_image(self, p: Point) -> Point {
        self.unturned(Point::new(
            p.x * self.cos - p.y * self.sin,
            p.x * self.sin + p.y * self.cos,
        ))
    }

    /// 版面里正放着的矩形换成图上的四点框，第一点是版面里的左上。
    pub(crate) fn rect_to_image(&self, rect: Rect) -> Quad {
        [
            (rect.left, rect.top),
            (rect.right, rect.top),
            (rect.right, rect.bottom),
            (rect.left, rect.bottom),
        ]
        .map(|(x, y)| self.to_image(Point::new(x, y)))
    }

    /// 图上的四点框在版面里占的范围。
    pub(crate) fn bounds(&self, quad: &Quad) -> Rect {
        Rect::around(quad.map(|p| self.to_layout(p)))
    }
}

/// 版面坐标里正放着的矩形。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub(crate) fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub(crate) fn around(points: impl IntoIterator<Item = Point>) -> Self {
        let mut rect = Self::new(
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for p in points {
            rect.left = rect.left.min(p.x);
            rect.top = rect.top.min(p.y);
            rect.right = rect.right.max(p.x);
            rect.bottom = rect.bottom.max(p.y);
        }
        rect
    }

    pub(crate) fn width(&self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub(crate) fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub(crate) fn center(&self) -> Point {
        Point::new(
            (self.left + self.right) / 2.0,
            (self.top + self.bottom) / 2.0,
        )
    }

    pub(crate) fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x <= self.right && p.y >= self.top && p.y <= self.bottom
    }

    pub(crate) fn union(&self, other: &Self) -> Self {
        Self::new(
            self.left.min(other.left),
            self.top.min(other.top),
            self.right.max(other.right),
            self.bottom.max(other.bottom),
        )
    }

    /// 左右方向重叠的长度（不重叠时为负）。
    pub(crate) fn overlap_x(&self, other: &Self) -> f32 {
        self.right.min(other.right) - self.left.max(other.left)
    }

    /// 上下方向重叠的长度（不重叠时为负）。
    pub(crate) fn overlap_y(&self, other: &Self) -> f32 {
        self.bottom.min(other.bottom) - self.top.max(other.top)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3
    }

    #[test]
    fn turning_and_back_is_the_identity() {
        let p = Point::new(30.0, 10.0);
        for turn in [0, 90, 180, 270] {
            let frame = Frame::new(100, 200, turn, 1.5);
            assert!(close(frame.to_image(frame.to_layout(p)), p), "{turn}");
        }
    }

    #[test]
    fn turned_pages_read_left_to_right() {
        // 顺时针转 90°：图上从上往下的一行变成从左往右
        let frame = Frame::new(100, 200, 90, 0.0);
        let (a, b) = (
            frame.to_layout(Point::new(50.0, 20.0)),
            frame.to_layout(Point::new(50.0, 120.0)),
        );
        assert!(b.x < a.x, "转过来以后朝左，说明要转 270 才对：{a:?} {b:?}");
        let frame = Frame::new(100, 200, 270, 0.0);
        let (a, b) = (
            frame.to_layout(Point::new(50.0, 20.0)),
            frame.to_layout(Point::new(50.0, 120.0)),
        );
        assert!(b.x > a.x && (a.y - b.y).abs() < 1e-3);
    }

    #[test]
    fn straightening_levels_a_skewed_line() {
        // 顺时针歪 2 度的横线
        let frame = Frame::new(1000, 1000, 0, 2.0);
        let dy = 500.0 * 2f32.to_radians().tan();
        let a = frame.to_layout(Point::new(100.0, 100.0));
        let b = frame.to_layout(Point::new(600.0, 100.0 + dy));
        assert!((a.y - b.y).abs() < 1e-2, "{a:?} {b:?}");
    }

    #[test]
    fn rects_measure_overlap() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(5.0, 20.0, 15.0, 30.0);
        assert_eq!(a.overlap_x(&b), 5.0);
        assert_eq!(a.overlap_y(&b), -10.0);
        assert_eq!(a.union(&b), Rect::new(0.0, 0.0, 15.0, 30.0));
        assert!(a.contains(Point::new(3.0, 3.0)) && !a.contains(Point::new(3.0, 30.0)));
    }
}
