/// A half-open rectangle. Right and bottom edges are exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn from_points(a: (i32, i32), b: (i32, i32)) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            width: a.0.abs_diff(b.0),
            height: a.1.abs_diff(b.1),
        }
    }

    pub fn right(self) -> i64 {
        i64::from(self.x) + i64::from(self.width)
    }

    pub fn bottom(self) -> i64 {
        i64::from(self.y) + i64::from(self.height)
    }

    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && i64::from(x) < self.right() && i64::from(y) < self.bottom()
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let width = self.right().min(other.right()) - i64::from(x);
        let height = self.bottom().min(other.bottom()) - i64::from(y);
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(Self {
            x,
            y,
            width: width as u32,
            height: height as u32,
        })
    }

    /// Returns the portion inside bounds, or an empty rectangle at a clamped origin.
    pub fn clamp_to(self, bounds: Self) -> Self {
        self.intersect(bounds).unwrap_or_else(|| Self {
            x: i64::from(self.x).clamp(i64::from(bounds.x), bounds.right()) as i32,
            y: i64::from(self.y).clamp(i64::from(bounds.y), bounds.bottom()) as i32,
            width: 0,
            height: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_uses_half_open_physical_coordinates() {
        let bounds = Rect::from_points((4, 8), (-8, -4));
        assert_eq!((bounds.x, bounds.y, bounds.width, bounds.height), (-8, -4, 12, 12));
        assert_eq!((bounds.right(), bounds.bottom()), (4, 8));
        assert!(bounds.contains(-8, -4));
        assert!(!bounds.contains(4, 0));
        assert!(!bounds.contains(0, 8));

        let crop = Rect::from_points((-10, 0), (2, 12));
        let expected = Rect::from_points((-8, 0), (2, 8));
        assert_eq!(crop.intersect(bounds), Some(expected));
        assert_eq!(crop.clamp_to(bounds), expected);

        let outside = Rect::from_points((4, 0), (6, 4));
        assert_eq!(outside.intersect(bounds), None);
        assert!(outside.clamp_to(bounds).is_empty());
        assert_eq!(outside.clamp_to(bounds).x, 4);
        assert!(!Rect::default().contains(0, 0));
    }

    #[test]
    fn edges_do_not_overflow_signed_coordinates() {
        let wide = Rect {
            x: i32::MAX,
            y: 0,
            width: u32::MAX,
            height: 1,
        };
        assert_eq!(wide.right(), i64::from(i32::MAX) + i64::from(u32::MAX));
        assert!(wide.contains(i32::MAX, 0));
        assert_eq!(wide.intersect(wide), Some(wide));
        assert_eq!(Rect::from_points((i32::MIN, 0), (i32::MAX, 0)).width, u32::MAX);
    }
}
