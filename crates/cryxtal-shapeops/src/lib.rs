use cryxtal_topology::{Point3, Solid, SolidBuilder, Vector3};
use truck_modeling::builder;
use truck_shapeops::{RobustSplitClosedEdgesAndFaces, SplitClosedEdgesAndFaces};
use thiserror::Error;

pub const DEFAULT_SHAPEOPS_TOLERANCE: f64 = 0.05;

#[derive(Error, Debug)]
pub enum Error {
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    #[error("boolean operation failed")]
    BooleanFailed,
    #[error(transparent)]
    Topology(#[from] cryxtal_topology::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn difference(base: &Solid, tool: &Solid, tol: f64) -> Result<Solid> {
    if tol <= 0.0 {
        return Err(Error::InvalidParameter("tolerance must be > 0".to_string()));
    }

    let (base, tool, back, scale) = normalize_pair(base, tool);
    let tol = (tol * scale).max(1.0e-6);
    let base = heal_solid(&base, tol);
    let mut inverted_tool = heal_solid(&tool, tol);
    inverted_tool.not();

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        truck_shapeops::and(&base, &inverted_tool, tol)
    }));
    match result {
        Ok(Some(solid)) => Ok(back(solid)),
        _ => Err(Error::BooleanFailed),
    }
}

pub fn union(base: &Solid, tool: &Solid, tol: f64) -> Result<Solid> {
    if tol <= 0.0 {
        return Err(Error::InvalidParameter("tolerance must be > 0".to_string()));
    }

    let (base, tool, back, scale) = normalize_pair(base, tool);
    let tol = (tol * scale).max(1.0e-6);
    let base = heal_solid(&base, tol);
    let tool = heal_solid(&tool, tol);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        truck_shapeops::or(&base, &tool, tol)
    }));
    match result {
        Ok(Some(solid)) => Ok(back(solid)),
        _ => Err(Error::BooleanFailed),
    }
}

fn normalize_pair(
    base: &Solid,
    tool: &Solid,
) -> (Solid, Solid, impl Fn(Solid) -> Solid, f64) {
    let mut min = None::<Point3>;
    let mut max = None::<Point3>;
    extend_bounds(&mut min, &mut max, base);
    extend_bounds(&mut min, &mut max, tool);
    let center = match (min, max) {
        (Some(min), Some(max)) => Point3::new(
            (min.x + max.x) * 0.5,
            (min.y + max.y) * 0.5,
            (min.z + max.z) * 0.5,
        ),
        _ => Point3::new(0.0, 0.0, 0.0),
    };
    let size = match (min, max) {
        (Some(min), Some(max)) => {
            let dx = (max.x - min.x).abs();
            let dy = (max.y - min.y).abs();
            let dz = (max.z - min.z).abs();
            dx.max(dy).max(dz)
        }
        _ => 0.0,
    };
    let target = 1000.0;
    let scale = if size > target { target / size } else { 1.0 };
    let offset = Vector3::new(-center.x, -center.y, -center.z);
    let back_offset = Vector3::new(center.x, center.y, center.z);
    let base = builder::translated(base, offset);
    let tool = builder::translated(tool, offset);
    let base = if scale != 1.0 {
        builder::scaled(&base, Point3::new(0.0, 0.0, 0.0), Vector3::new(scale, scale, scale))
    } else {
        base
    };
    let tool = if scale != 1.0 {
        builder::scaled(&tool, Point3::new(0.0, 0.0, 0.0), Vector3::new(scale, scale, scale))
    } else {
        tool
    };
    let back = move |solid: Solid| {
        let solid = if scale != 1.0 {
            let inv = 1.0 / scale;
            builder::scaled(
                &solid,
                Point3::new(0.0, 0.0, 0.0),
                Vector3::new(inv, inv, inv),
            )
        } else {
            solid
        };
        builder::translated(&solid, back_offset)
    };
    (base, tool, back, scale)
}

fn extend_bounds(min: &mut Option<Point3>, max: &mut Option<Point3>, solid: &Solid) {
    for shell in solid.boundaries() {
        for vertex in shell.vertex_iter() {
            let p = vertex.point();
            if let (Some(min_pt), Some(max_pt)) = (min.as_ref(), max.as_ref()) {
                *min = Some(Point3::new(
                    min_pt.x.min(p.x),
                    min_pt.y.min(p.y),
                    min_pt.z.min(p.z),
                ));
                *max = Some(Point3::new(
                    max_pt.x.max(p.x),
                    max_pt.y.max(p.y),
                    max_pt.z.max(p.z),
                ));
            } else {
                *min = Some(p);
                *max = Some(p);
            }
        }
    }
}

fn heal_solid(solid: &Solid, tol: f64) -> Solid {
    let try_simple = || {
        let mut compressed = solid.compress();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compressed.split_closed_edges_and_faces(tol);
        }));
        Solid::extract(compressed)
    };

    if let Ok(solid) = try_simple() {
        return solid;
    }

    let mut compressed = solid.compress();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compressed.robust_split_closed_edges_and_faces(tol);
    }));
    Solid::extract(compressed).unwrap_or_else(|_| solid.clone())
}

pub fn wall_from_polyline(
    points: &[Point3],
    thickness: f64,
    height: f64,
    tol: f64,
) -> Result<Solid> {
    let points = sanitize_polyline(points, tol);
    if points.len() < 2 {
        return Err(Error::InvalidParameter(
            "wall path needs at least 2 points".to_string(),
        ));
    }
    if thickness <= 0.0 {
        return Err(Error::InvalidParameter(
            "thickness must be > 0".to_string(),
        ));
    }
    if height <= 0.0 {
        return Err(Error::InvalidParameter(
            "height must be > 0".to_string(),
        ));
    }
    if tol <= 0.0 {
        return Err(Error::InvalidParameter(
            "tolerance must be > 0".to_string(),
        ));
    }

    if points.len() == 2 {
        return Ok(SolidBuilder::wall_segment(
            points[0],
            points[1],
            thickness,
            height,
        )?);
    }

    let outline = wall_outline(&points, thickness, tol)?;
    Ok(SolidBuilder::extrude_polygon(&outline, height)?)
}

pub fn wall_outline_points(points: &[Point3], thickness: f64, tol: f64) -> Result<Vec<Point3>> {
    let points = sanitize_polyline(points, tol);
    if points.len() < 2 {
        return Err(Error::InvalidParameter(
            "wall path needs at least 2 points".to_string(),
        ));
    }
    if thickness <= 0.0 {
        return Err(Error::InvalidParameter(
            "thickness must be > 0".to_string(),
        ));
    }
    if tol <= 0.0 {
        return Err(Error::InvalidParameter(
            "tolerance must be > 0".to_string(),
        ));
    }

    wall_outline(&points, thickness, tol)
}

#[derive(Clone, Debug)]
pub struct WallOffsets {
    pub left: Vec<Point3>,
    pub right: Vec<Point3>,
    pub base_z: f64,
}

pub fn wall_offset_paths(points: &[Point3], thickness: f64, tol: f64) -> Result<WallOffsets> {
    let points = sanitize_polyline(points, tol);
    if points.len() < 2 {
        return Err(Error::InvalidParameter(
            "wall path needs at least 2 points".to_string(),
        ));
    }
    if thickness <= 0.0 {
        return Err(Error::InvalidParameter(
            "thickness must be > 0".to_string(),
        ));
    }
    if tol <= 0.0 {
        return Err(Error::InvalidParameter(
            "tolerance must be > 0".to_string(),
        ));
    }

    let limits = [1.0e9, 64.0, 16.0, 4.0];
    let mut last_error = None;
    let eps = tol.max(1.0e-6);
    for &limit in &limits {
        match wall_offsets_with_limit(&points, thickness, tol, limit) {
            Ok((left, right, outline, base_z)) => {
                if !outline_self_intersects(&outline, eps) {
                    return Ok(WallOffsets { left, right, base_z });
                }
            }
            Err(err) => last_error = Some(err),
        }
    }

    Err(last_error.unwrap_or_else(|| {
        Error::InvalidParameter("wall outline is self-intersecting".to_string())
    }))
}

fn wall_offsets_with_limit(
    points: &[Point3],
    thickness: f64,
    tol: f64,
    miter_limit: f64,
) -> Result<(Vec<Point3>, Vec<Point3>, Vec<Point3>, f64)> {
    let base_z = points[0].z;
    for point in &points[1..] {
        if (point.z - base_z).abs() > 1.0e-6 {
            return Err(Error::InvalidParameter(
                "wall points must be coplanar in Z".to_string(),
            ));
        }
    }

    let half = thickness * 0.5;
    let eps = tol.max(1.0e-6);
    let mut dirs: Vec<Vec2> = Vec::new();
    let mut norms: Vec<Vec2> = Vec::new();
    for window in points.windows(2) {
        let start = Vec2::new(window[0].x, window[0].y);
        let end = Vec2::new(window[1].x, window[1].y);
        let dir = (end - start)
            .normalized()
            .ok_or_else(|| Error::InvalidParameter("wall segment too small".to_string()))?;
        let norm = dir.perp();
        dirs.push(dir);
        norms.push(norm);
    }

    let mut left: Vec<Vec2> = Vec::new();
    let mut right: Vec<Vec2> = Vec::new();

    let start = Vec2::new(points[0].x, points[0].y);
    left.push(start + norms[0] * half);
    right.push(start - norms[0] * half);

    for idx in 1..points.len() - 1 {
        let point = Vec2::new(points[idx].x, points[idx].y);
        let dir_prev = dirs[idx - 1];
        let dir_next = dirs[idx];
        let norm_prev = norms[idx - 1];
        let norm_next = norms[idx];

        left.extend(join_offset(
            point,
            dir_prev,
            dir_next,
            norm_prev,
            norm_next,
            1.0,
            half,
            eps,
            miter_limit,
        ));
        right.extend(join_offset(
            point,
            dir_prev,
            dir_next,
            -norm_prev,
            -norm_next,
            -1.0,
            half,
            eps,
            miter_limit,
        ));
    }

    let end = Vec2::new(points[points.len() - 1].x, points[points.len() - 1].y);
    let last_norm = *norms.last().unwrap_or(&Vec2::new(0.0, 0.0));
    left.push(end + last_norm * half);
    right.push(end - last_norm * half);

    let mut left_points = Vec::with_capacity(left.len());
    let mut right_points = Vec::with_capacity(right.len());
    for point in &left {
        left_points.push(Point3::new(point.x, point.y, base_z));
    }
    for point in &right {
        right_points.push(Point3::new(point.x, point.y, base_z));
    }

    let mut outline: Vec<Point3> = Vec::new();
    outline.extend(left_points.iter().cloned());
    outline.extend(right_points.iter().rev().cloned());
    let outline = remove_repeated_points(outline, eps);

    if outline.len() < 3 {
        return Err(Error::InvalidParameter(
            "wall outline is too small".to_string(),
        ));
    }

    Ok((left_points, right_points, outline, base_z))
}

pub fn sanitize_polyline(points: &[Point3], tol: f64) -> Vec<Point3> {
    let eps = tol.max(1.0e-6);
    let mut filtered: Vec<Point3> = Vec::new();
    for point in points {
        let keep = match filtered.last() {
            Some(prev) => {
                let dx = point.x - prev.x;
                let dy = point.y - prev.y;
                let dz = point.z - prev.z;
                (dx * dx + dy * dy + dz * dz).sqrt() > eps
            }
            None => true,
        };
        if keep {
            filtered.push(*point);
        }
    }
    filtered
}

#[derive(Clone, Copy, Debug)]
struct Vec2 {
    x: f64,
    y: f64,
}

impl Vec2 {
    const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    fn length(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }

    fn normalized(self) -> Option<Self> {
        let len = self.length();
        if len <= 1.0e-12 {
            None
        } else {
            Some(Self::new(self.x / len, self.y / len))
        }
    }

    fn perp(self) -> Self {
        Self::new(-self.y, self.x)
    }

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    fn cross(self, other: Self) -> f64 {
        self.x * other.y - self.y * other.x
    }
}

impl std::ops::Add for Vec2 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl std::ops::Sub for Vec2 {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self::Output {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl std::ops::Mul<f64> for Vec2 {
    type Output = Self;
    fn mul(self, rhs: f64) -> Self::Output {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl std::ops::Neg for Vec2 {
    type Output = Self;
    fn neg(self) -> Self::Output {
        Self::new(-self.x, -self.y)
    }
}

fn wall_outline(points: &[Point3], thickness: f64, tol: f64) -> Result<Vec<Point3>> {
    let limits = [1.0e9, 64.0, 16.0, 4.0];
    let mut last_error = None;
    let eps = tol.max(1.0e-6);
    for &limit in &limits {
        match wall_outline_with_limit(points, thickness, tol, limit) {
            Ok(outline) => {
                if !outline_self_intersects(&outline, eps) {
                    return Ok(outline);
                }
            }
            Err(err) => last_error = Some(err),
        }
    }

    Err(last_error.unwrap_or_else(|| {
        Error::InvalidParameter("wall outline is self-intersecting".to_string())
    }))
}

fn wall_outline_with_limit(
    points: &[Point3],
    thickness: f64,
    tol: f64,
    miter_limit: f64,
) -> Result<Vec<Point3>> {
    if points.len() < 2 {
        return Err(Error::InvalidParameter(
            "wall path needs at least 2 points".to_string(),
        ));
    }

    let base_z = points[0].z;
    for point in &points[1..] {
        if (point.z - base_z).abs() > 1.0e-6 {
            return Err(Error::InvalidParameter(
                "wall points must be coplanar in Z".to_string(),
            ));
        }
    }

    let half = thickness * 0.5;
    let eps = tol.max(1.0e-6);
    let mut dirs: Vec<Vec2> = Vec::new();
    let mut norms: Vec<Vec2> = Vec::new();
    for window in points.windows(2) {
        let start = Vec2::new(window[0].x, window[0].y);
        let end = Vec2::new(window[1].x, window[1].y);
        let dir = (end - start)
            .normalized()
            .ok_or_else(|| Error::InvalidParameter("wall segment too small".to_string()))?;
        let norm = dir.perp();
        dirs.push(dir);
        norms.push(norm);
    }

    let mut left: Vec<Vec2> = Vec::new();
    let mut right: Vec<Vec2> = Vec::new();

    let start = Vec2::new(points[0].x, points[0].y);
    left.push(start + norms[0] * half);
    right.push(start - norms[0] * half);

    for idx in 1..points.len() - 1 {
        let point = Vec2::new(points[idx].x, points[idx].y);
        let dir_prev = dirs[idx - 1];
        let dir_next = dirs[idx];
        let norm_prev = norms[idx - 1];
        let norm_next = norms[idx];

        left.extend(join_offset(
            point,
            dir_prev,
            dir_next,
            norm_prev,
            norm_next,
            1.0,
            half,
            eps,
            miter_limit,
        ));
        right.extend(join_offset(
            point,
            dir_prev,
            dir_next,
            -norm_prev,
            -norm_next,
            -1.0,
            half,
            eps,
            miter_limit,
        ));
    }

    let end = Vec2::new(points[points.len() - 1].x, points[points.len() - 1].y);
    let last_norm = *norms.last().unwrap_or(&Vec2::new(0.0, 0.0));
    left.push(end + last_norm * half);
    right.push(end - last_norm * half);

    let mut outline: Vec<Point3> = Vec::new();
    for point in &left {
        outline.push(Point3::new(point.x, point.y, base_z));
    }
    for point in right.iter().rev() {
        outline.push(Point3::new(point.x, point.y, base_z));
    }

    let outline = remove_repeated_points(outline, eps);
    if outline.len() < 3 {
        return Err(Error::InvalidParameter(
            "wall outline is too small".to_string(),
        ));
    }
    Ok(outline)
}

fn join_offset(
    point: Vec2,
    dir_prev: Vec2,
    dir_next: Vec2,
    norm_prev: Vec2,
    norm_next: Vec2,
    side_sign: f64,
    half: f64,
    eps: f64,
    miter_limit: f64,
) -> Vec<Vec2> {
    let p0 = point + norm_prev * half;
    let p1 = point + norm_next * half;

    let turn = dir_prev.cross(dir_next);
    let is_outer = turn * side_sign > eps;
    if let Some(intersection) = line_intersection(p0, dir_prev, p1, dir_next, eps) {
        let miter_len = (intersection - point).length();
        if !is_outer || miter_len <= miter_limit * half {
            return vec![intersection];
        }
    }

    vec![p0, p1]
}

fn line_intersection(
    p0: Vec2,
    d0: Vec2,
    p1: Vec2,
    d1: Vec2,
    eps: f64,
) -> Option<Vec2> {
    let denom = d0.cross(d1);
    if denom.abs() <= eps {
        return None;
    }
    let t = (p1 - p0).cross(d1) / denom;
    Some(p0 + d0 * t)
}

fn outline_self_intersects(points: &[Point3], eps: f64) -> bool {
    let count = points.len();
    if count < 4 {
        return false;
    }
    for i in 0..count {
        let a0 = to_vec2(points[i]);
        let a1 = to_vec2(points[(i + 1) % count]);
        for j in (i + 1)..count {
            let b0 = to_vec2(points[j]);
            let b1 = to_vec2(points[(j + 1) % count]);
            if edges_adjacent(i, j, count) {
                continue;
            }
            if segments_intersect(a0, a1, b0, b1, eps) {
                return true;
            }
        }
    }
    false
}

fn edges_adjacent(i: usize, j: usize, count: usize) -> bool {
    if i == j {
        return true;
    }
    let i_next = (i + 1) % count;
    let j_next = (j + 1) % count;
    i_next == j || j_next == i
}

fn to_vec2(point: Point3) -> Vec2 {
    Vec2::new(point.x, point.y)
}

fn segments_intersect(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2, eps: f64) -> bool {
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);

    if o1.abs() <= eps && on_segment(a0, a1, b0, eps) {
        return true;
    }
    if o2.abs() <= eps && on_segment(a0, a1, b1, eps) {
        return true;
    }
    if o3.abs() <= eps && on_segment(b0, b1, a0, eps) {
        return true;
    }
    if o4.abs() <= eps && on_segment(b0, b1, a1, eps) {
        return true;
    }

    (o1 > eps && o2 < -eps || o1 < -eps && o2 > eps)
        && (o3 > eps && o4 < -eps || o3 < -eps && o4 > eps)
}

fn orient(a: Vec2, b: Vec2, c: Vec2) -> f64 {
    (b - a).cross(c - a)
}

fn on_segment(a: Vec2, b: Vec2, p: Vec2, eps: f64) -> bool {
    let min_x = a.x.min(b.x) - eps;
    let max_x = a.x.max(b.x) + eps;
    let min_y = a.y.min(b.y) - eps;
    let max_y = a.y.max(b.y) + eps;
    p.x >= min_x && p.x <= max_x && p.y >= min_y && p.y <= max_y
}

fn remove_repeated_points(points: Vec<Point3>, eps: f64) -> Vec<Point3> {
    let mut filtered: Vec<Point3> = Vec::new();
    for point in points {
        let keep = match filtered.last() {
            Some(prev) => {
                let dx = point.x - prev.x;
                let dy = point.y - prev.y;
                let dz = point.z - prev.z;
                (dx * dx + dy * dy + dz * dz).sqrt() > eps
            }
            None => true,
        };
        if keep {
            filtered.push(point);
        }
    }
    if filtered.len() >= 2 {
        let first = filtered[0];
        let last = filtered[filtered.len() - 1];
        let dx = first.x - last.x;
        let dy = first.y - last.y;
        let dz = first.z - last.z;
        if (dx * dx + dy * dy + dz * dz).sqrt() <= eps {
            filtered.pop();
        }
    }
    filtered
}

pub fn plate_with_hole(
    width: f64,
    height: f64,
    thickness: f64,
    hole_diameter: f64,
    tol: f64,
) -> Result<Solid> {
    if hole_diameter <= 0.0 {
        return Err(Error::InvalidParameter(
            "hole_diameter must be > 0".to_string(),
        ));
    }
    if hole_diameter >= width.min(height) {
        return Err(Error::InvalidParameter(
            "hole_diameter must be smaller than width and height".to_string(),
        ));
    }

    let plate = SolidBuilder::plate(width, height, thickness)?;
    let radius = hole_diameter * 0.5;
    let clearance = thickness * 0.1;
    let center = Point3::new(width * 0.5, height * 0.5, -clearance);
    let cylinder = SolidBuilder::cylinder_z(center, radius, thickness + 2.0 * clearance)?;

    difference(&plate, &cylinder, tol)
}
