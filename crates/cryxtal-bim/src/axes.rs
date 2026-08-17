use cryxtal_geometry::{Point2, Vector2};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AxisDirection {
    X,
    Y,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AxisLine2 {
    pub label: String,
    pub origin: Point2,
    pub direction: Vector2,
    pub direction_kind: AxisDirection,
}

impl AxisLine2 {
    pub fn orthogonal_x(label: impl Into<String>, origin: Point2, offset_y: f64) -> Self {
        Self {
            label: label.into(),
            origin: Point2::new(origin.x, origin.y + offset_y),
            direction: Vector2::new(1.0, 0.0),
            direction_kind: AxisDirection::X,
        }
    }

    pub fn orthogonal_y(label: impl Into<String>, origin: Point2, offset_x: f64) -> Self {
        Self {
            label: label.into(),
            origin: Point2::new(origin.x + offset_x, origin.y),
            direction: Vector2::new(0.0, 1.0),
            direction_kind: AxisDirection::Y,
        }
    }

    pub fn point_at(&self, t: f64) -> Point2 {
        self.origin + self.direction * t
    }

    pub fn closest_point(&self, point: Point2) -> Point2 {
        let v = point - self.origin;
        let denom = self.direction.x * self.direction.x + self.direction.y * self.direction.y;
        if denom.abs() <= 1.0e-12 {
            return self.origin;
        }
        let t = (v.x * self.direction.x + v.y * self.direction.y) / denom;
        self.point_at(t)
    }

    pub fn intersection(&self, other: &AxisLine2) -> Option<Point2> {
        let p = self.origin;
        let r = self.direction;
        let q = other.origin;
        let s = other.direction;
        let denom = cross2(r, s);
        if denom.abs() <= 1.0e-12 {
            return None;
        }
        let t = cross2(q - p, s) / denom;
        Some(p + r * t)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AxisGrid2 {
    pub origin: Point2,
    pub x_axes: Vec<AxisLine2>,
    pub y_axes: Vec<AxisLine2>,
}

impl AxisGrid2 {
    pub fn new(origin: Point2, x_axes: Vec<AxisLine2>, y_axes: Vec<AxisLine2>) -> Self {
        Self { origin, x_axes, y_axes }
    }

    pub fn intersections(&self) -> Vec<AxisIntersection> {
        let mut intersections = Vec::new();
        for x_axis in &self.x_axes {
            for y_axis in &self.y_axes {
                if let Some(point) = x_axis.intersection(y_axis) {
                    intersections.push(AxisIntersection {
                        x_label: x_axis.label.clone(),
                        y_label: y_axis.label.clone(),
                        point,
                    });
                }
            }
        }
        intersections
    }

    pub fn intersection_points(&self) -> Vec<Point2> {
        self.intersections().into_iter().map(|hit| hit.point).collect()
    }

    pub fn bounds(&self) -> Option<(Point2, Point2)> {
        if self.x_axes.is_empty() || self.y_axes.is_empty() {
            return None;
        }
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;

        for axis in &self.y_axes {
            min_x = min_x.min(axis.origin.x);
            max_x = max_x.max(axis.origin.x);
        }
        for axis in &self.x_axes {
            min_y = min_y.min(axis.origin.y);
            max_y = max_y.max(axis.origin.y);
        }

        if min_x.is_finite() && min_y.is_finite() {
            Some((Point2::new(min_x, min_y), Point2::new(max_x, max_y)))
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AxisIntersection {
    pub x_label: String,
    pub y_label: String,
    pub point: Point2,
}

fn cross2(a: Vector2, b: Vector2) -> f64 {
    a.x * b.y - a.y * b.x
}
