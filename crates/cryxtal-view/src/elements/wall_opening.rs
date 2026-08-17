use anyhow::{Context, Result};
use cryxtal_base::Guid;
use cryxtal_bim::{BimCategory, BimElement, ParameterSet, ParameterValue};
use cryxtal_shapeops::{
    difference, union, wall_from_polyline, wall_offset_paths, wall_outline_points,
    DEFAULT_SHAPEOPS_TOLERANCE,
};
use cryxtal_topology::{Point3, Solid, SolidBuilder, Vector3, Wire};
use truck_modeling::{builder, Rad};

#[derive(Clone, Copy, Debug)]
pub struct OpeningData {
    pub index: usize,
    pub width: f64,
    pub height: f64,
    pub center_x: f64,
    pub center_z: f64,
}

#[derive(Clone, Copy, Debug)]
struct WallData {
    start: Point3,
    length: f64,
    thickness: f64,
    height: f64,
    angle: f64,
}

#[derive(Clone, Copy, Debug)]
struct OpeningRect {
    min_x: f64,
    max_x: f64,
    min_z: f64,
    max_z: f64,
    cut_bottom: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WallType {
    Segment,
    Polyline,
}

#[derive(Clone, Debug)]
struct WallPolyline {
    points: Vec<Point3>,
    thickness: f64,
    height: f64,
}

#[derive(Clone, Copy, Debug)]
struct PolylineOpening {
    segment: usize,
    data: OpeningData,
}

pub fn apply_wall_opening(
    element: &mut BimElement,
    world_center: Point3,
    opening_width: f64,
    opening_height: f64,
) -> Result<OpeningData> {
    if element.category != BimCategory::Wall {
        anyhow::bail!("opening can only be applied to wall elements");
    }
    if opening_width <= 0.0 {
        anyhow::bail!("opening width must be > 0");
    }
    if opening_height <= 0.0 {
        anyhow::bail!("opening height must be > 0");
    }

    let wall_type = wall_type(element);
    let (wall, segment_index) = match wall_type {
        WallType::Segment => (wall_segment_data(element, None)?, None),
        WallType::Polyline => {
            let polyline = wall_polyline_data(element)?;
            let segment =
                nearest_segment_index(&polyline.points, world_center, polyline.thickness)?;
            let wall = wall_segment_from_points(
                &polyline.points,
                polyline.thickness,
                polyline.height,
                segment,
            )?;
            (wall, Some(segment))
        }
    };
    let margin = opening_margin(wall.thickness);
    if wall.length <= margin * 2.0 {
        anyhow::bail!("wall length is too small for opening");
    }
    if wall.height <= margin * 2.0 {
        anyhow::bail!("wall height is too small for opening");
    }

    let max_width = (wall.length - margin * 2.0).max(0.0);
    let max_height = (wall.height - margin * 2.0).max(0.0);
    let opening_width = opening_width.min(max_width);
    let opening_height = opening_height.min(max_height);
    if opening_width <= 0.0 || opening_height <= 0.0 {
        anyhow::bail!("opening is too large for wall");
    }

    let local = world_to_wall_local(world_center, wall.start, wall.angle);
    let half_width = opening_width * 0.5;
    let half_height = opening_height * 0.5;
    let center_x = local
        .x
        .clamp(half_width + margin, wall.length - half_width - margin);
    let min_center_z = half_height;
    let max_center_z = (wall.height - half_height - margin).max(min_center_z);
    let center_z = local.z.clamp(min_center_z, max_center_z);

    let next_index = opening_count(element).saturating_add(1).max(1);
    element.insert_parameter(
        "OpeningCount",
        ParameterValue::Integer(next_index as i64),
    );
    let prefix = format!("Opening{next_index}");
    element.insert_parameter(format!("{prefix}Width"), ParameterValue::Number(opening_width));
    element.insert_parameter(format!("{prefix}Height"), ParameterValue::Number(opening_height));
    element.insert_parameter(format!("{prefix}CenterX"), ParameterValue::Number(center_x));
    element.insert_parameter(format!("{prefix}CenterZ"), ParameterValue::Number(center_z));
    if let Some(segment) = segment_index {
        element.insert_parameter(
            format!("{prefix}Segment"),
            ParameterValue::Integer(segment as i64),
        );
    }

    rebuild_wall_from_openings(element)?;
    read_opening_from_wall(element, next_index)
}

pub fn rebuild_wall_from_openings(element: &mut BimElement) -> Result<()> {
    if element.category != BimCategory::Wall {
        anyhow::bail!("openings can only be applied to wall elements");
    }
    match wall_type(element) {
        WallType::Segment => {
            let wall = wall_segment_data(element, None)?;
            let margin = opening_margin(wall.thickness);

            let openings = collect_openings(element, wall.length, wall.height, margin)?;
            ensure_openings_do_not_overlap(&openings)?;
            element.geometry = build_wall_with_openings(
                wall.start,
                wall.length,
                wall.thickness,
                wall.height,
                wall.angle,
                &openings,
            )?;
        }
        WallType::Polyline => {
            let polyline = wall_polyline_data(element)?;
            let margin = opening_margin(polyline.thickness);
            let outline = wall_outline_points(
                &polyline.points,
                polyline.thickness,
                DEFAULT_SHAPEOPS_TOLERANCE,
            )
            .context("failed to build wall outline")?;
            let openings = collect_polyline_openings(
                element,
                &polyline.points,
                polyline.thickness,
                polyline.height,
                margin,
                &outline,
            )?;
            ensure_polyline_openings_do_not_overlap(&openings)?;

            if openings.is_empty() {
                element.geometry = wall_from_polyline(
                    &polyline.points,
                    polyline.thickness,
                    polyline.height,
                    DEFAULT_SHAPEOPS_TOLERANCE,
                )
                .context("failed to build wall polyline")?;
                return Ok(());
            }

            if openings_debug_enabled() {
                eprintln!(
                    "[opening-debug] wall polyline points={:?} thickness={} height={} outline_len={} openings={}",
                    polyline.points,
                    polyline.thickness,
                    polyline.height,
                    outline.len(),
                    openings.len()
                );
                for opening in &openings {
                    eprintln!(
                        "[opening-debug] opening idx={} seg={} w={} h={} cx={} cz={}",
                        opening.data.index,
                        opening.segment,
                        opening.data.width,
                        opening.data.height,
                        opening.data.center_x,
                        opening.data.center_z
                    );
                }
            }

            if let Ok(solid) = build_polyline_wall_with_openings_boolean(
                &polyline.points,
                polyline.thickness,
                polyline.height,
                &openings,
            ) {
                element.geometry = solid;
            } else {
                if openings_debug_enabled() {
                    eprintln!("[opening-debug] boolean path failed, using band fallback");
                }
                element.geometry = build_polyline_wall_with_openings_outline(
                    &polyline.points,
                    &outline,
                    polyline.thickness,
                    polyline.height,
                    &openings,
                )?;
            }
        }
    }

    Ok(())
}

pub fn read_opening_from_wall(element: &BimElement, index: usize) -> Result<OpeningData> {
    let prefix = format!("Opening{index}");
    let width = read_number(element, &format!("{prefix}Width"))?;
    let height = read_number(element, &format!("{prefix}Height"))?;
    let center_x = read_number(element, &format!("{prefix}CenterX"))?;
    let center_z = read_number(element, &format!("{prefix}CenterZ"))?;
    Ok(OpeningData {
        index,
        width,
        height,
        center_x,
        center_z,
    })
}

pub fn build_opening_element(host: &BimElement, data: &OpeningData) -> Result<BimElement> {
    if host.category != BimCategory::Wall {
        anyhow::bail!("host element is not a wall");
    }
    let wall = wall_segment_for_opening(host, data.index)?;
    let solid = build_opening_solid(&wall, data)?;

    let mut parameters = ParameterSet::new();
    parameters.insert("Width".to_string(), ParameterValue::Number(data.width));
    parameters.insert("Height".to_string(), ParameterValue::Number(data.height));
    parameters.insert("CenterX".to_string(), ParameterValue::Number(data.center_x));
    parameters.insert("CenterZ".to_string(), ParameterValue::Number(data.center_z));
    parameters.insert(
        "OpeningIndex".to_string(),
        ParameterValue::Integer(data.index as i64),
    );
    parameters.insert(
        "HostGuid".to_string(),
        ParameterValue::Text(host.guid.to_string()),
    );
    parameters.insert(
        "HostName".to_string(),
        ParameterValue::Text(host.name.clone()),
    );
    parameters.insert(
        "Thickness".to_string(),
        ParameterValue::Number(wall.thickness),
    );

    let name = format!("Opening {}", data.index);
    Ok(BimElement::new(
        Guid::new(),
        name,
        BimCategory::Opening,
        parameters,
        solid,
    ))
}

pub fn sync_opening_from_wall(opening: &mut BimElement, host: &BimElement) -> Result<()> {
    if opening.category != BimCategory::Opening {
        anyhow::bail!("syncing requires an opening element");
    }
    if host.category != BimCategory::Wall {
        anyhow::bail!("syncing requires a wall host");
    }
    let index = read_opening_index(opening)?;
    let data = read_opening_from_wall(host, index)?;
    let wall = wall_segment_for_opening(host, index)?;
    update_opening_parameters(opening, host, wall.thickness, &data);
    opening.geometry = build_opening_solid(&wall, &data)?;
    Ok(())
}

pub fn opening_horizontal_planes(element: &BimElement) -> Result<Vec<f64>> {
    if element.category != BimCategory::Wall {
        return Ok(Vec::new());
    }
    if wall_type(element) != WallType::Polyline {
        return Ok(Vec::new());
    }
    let polyline = wall_polyline_data(element)?;
    let base_z = polyline.points.first().map(|p| p.z).unwrap_or(0.0);
    let height = polyline.height;
    let count = opening_count_from_params(&element.parameters);
    if count == 0 {
        return Ok(Vec::new());
    }

    let eps = 1.0e-6;
    let mut planes = Vec::new();
    for index in 1..=count {
        let prefix = format!("Opening{index}");
        let height = match read_number(element, &format!("{prefix}Height")) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let center_z = match read_number(element, &format!("{prefix}CenterZ")) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if height <= 0.0 {
            continue;
        }
        let half = height * 0.5;
        let min_z = (center_z - half).max(0.0);
        let max_z = (center_z + half).min(height);
        if max_z - min_z <= eps {
            continue;
        }
        planes.push(base_z + min_z);
        planes.push(base_z + max_z);
    }

    planes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    planes.dedup_by(|a, b| (*a - *b).abs() <= eps);
    Ok(planes)
}

pub fn opening_index_at_point(element: &BimElement, world_point: Point3) -> Result<Option<usize>> {
    if element.category != BimCategory::Wall {
        anyhow::bail!("opening lookup expects a wall element");
    }
    let wall_type = wall_type(element);
    let (wall_segment, polyline_points, polyline_dims) = if wall_type == WallType::Segment {
        (Some(wall_segment_data(element, None)?), None, None)
    } else {
        let points = wall_path_points(element)?;
        let (thickness, height) = wall_thickness_height(element)?;
        (None, Some(points), Some((thickness, height)))
    };
    let count = opening_count(element);
    if count == 0 {
        return Ok(None);
    }

    let eps = 1.0e-4;
    for index in 1..=count {
        let prefix = format!("Opening{index}");
        let width_key = format!("{prefix}Width");
        let height_key = format!("{prefix}Height");
        let center_x_key = format!("{prefix}CenterX");
        let center_z_key = format!("{prefix}CenterZ");

        let width = match read_number(element, &width_key) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let height = match read_number(element, &height_key) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let center_x = match read_number(element, &center_x_key) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let center_z = match read_number(element, &center_z_key) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if width <= 0.0 || height <= 0.0 {
            continue;
        }

        let wall = if let Some(wall) = wall_segment {
            wall
        } else {
            let points = match polyline_points.as_ref() {
                Some(points) => points,
                None => continue,
            };
            let (thickness, height) = match polyline_dims {
                Some(values) => values,
                None => continue,
            };
            let segment = match opening_segment_from_wall(element, index) {
                Ok(value) => value,
                Err(_) => continue,
            };
            match wall_segment_from_points(points, thickness, height, segment) {
                Ok(value) => value,
                Err(_) => continue,
            }
        };
        let local = world_to_wall_local(world_point, wall.start, wall.angle);

        let half_width = width * 0.5;
        let half_height = height * 0.5;
        let min_x = center_x - half_width - eps;
        let max_x = center_x + half_width + eps;
        let min_z = center_z - half_height - eps;
        let max_z = center_z + half_height + eps;
        if local.x >= min_x && local.x <= max_x && local.z >= min_z && local.z <= max_z {
            return Ok(Some(index));
        }
    }

    Ok(None)
}

fn update_opening_parameters(
    opening: &mut BimElement,
    host: &BimElement,
    thickness: f64,
    data: &OpeningData,
) {
    opening.insert_parameter("Width", ParameterValue::Number(data.width));
    opening.insert_parameter("Height", ParameterValue::Number(data.height));
    opening.insert_parameter("CenterX", ParameterValue::Number(data.center_x));
    opening.insert_parameter("CenterZ", ParameterValue::Number(data.center_z));
    opening.insert_parameter(
        "OpeningIndex",
        ParameterValue::Integer(data.index as i64),
    );
    opening.insert_parameter(
        "HostGuid",
        ParameterValue::Text(host.guid.to_string()),
    );
    opening.insert_parameter(
        "HostName",
        ParameterValue::Text(host.name.clone()),
    );
    opening.insert_parameter("Thickness", ParameterValue::Number(thickness));
}

fn read_opening_index(opening: &BimElement) -> Result<usize> {
    match opening.parameters.get("OpeningIndex") {
        Some(ParameterValue::Integer(value)) if *value > 0 => Ok(*value as usize),
        _ => anyhow::bail!("opening index is missing"),
    }
}

fn opening_segment_from_wall(element: &BimElement, index: usize) -> Result<usize> {
    let key = format!("Opening{index}Segment");
    match element.parameters.get(&key) {
        Some(ParameterValue::Integer(value)) if *value >= 0 => Ok(*value as usize),
        _ => anyhow::bail!("opening segment index is missing"),
    }
}

fn opening_count(element: &BimElement) -> usize {
    opening_count_from_params(&element.parameters)
}

fn opening_count_from_params(parameters: &ParameterSet) -> usize {
    let count = match parameters.get("OpeningCount") {
        Some(ParameterValue::Integer(value)) if *value > 0 => *value as usize,
        Some(ParameterValue::Number(value)) if *value > 0.0 => value.floor() as usize,
        _ => 0,
    };
    if count > 0 {
        return count;
    }

    parameters
        .keys()
        .filter_map(|key| parse_opening_index(key.as_str()))
        .max()
        .unwrap_or(0)
}

fn parse_opening_index(key: &str) -> Option<usize> {
    if !key.starts_with("Opening") {
        return None;
    }
    let rest = &key["Opening".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let index: usize = digits.parse().ok()?;
    let suffix = &rest[digits.len()..];
    match suffix {
        "Width" | "Height" | "CenterX" | "CenterZ" | "Segment" => Some(index),
        _ => None,
    }
}

fn nearest_segment_index(
    points: &[Point3],
    world_point: Point3,
    thickness: f64,
) -> Result<usize> {
    if points.len() < 2 {
        anyhow::bail!("wall path needs at least 2 points");
    }
    let max_dist = thickness * 0.5 + opening_margin(thickness);
    let mut best_index = None;
    let mut best_dist = f64::MAX;
    for idx in 0..points.len() - 1 {
        let start = points[idx];
        let end = points[idx + 1];
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let len2 = dx * dx + dy * dy;
        if len2 <= 1.0e-12 {
            continue;
        }
        let t = ((world_point.x - start.x) * dx + (world_point.y - start.y) * dy) / len2;
        let t = t.clamp(0.0, 1.0);
        let proj_x = start.x + dx * t;
        let proj_y = start.y + dy * t;
        let dxp = world_point.x - proj_x;
        let dyp = world_point.y - proj_y;
        let dist2 = dxp * dxp + dyp * dyp;
        let dist = dist2.sqrt();
        if dist > max_dist {
            continue;
        }
        if dist2 < best_dist {
            best_dist = dist2;
            best_index = Some(idx);
        }
    }
    if let Some(index) = best_index {
        return Ok(index);
    }

    let mut fallback_index = None;
    let mut fallback_dist = f64::MAX;
    for idx in 0..points.len() - 1 {
        let start = points[idx];
        let end = points[idx + 1];
        let dx = end.x - start.x;
        let dy = end.y - start.y;
        let len2 = dx * dx + dy * dy;
        if len2 <= 1.0e-12 {
            continue;
        }
        let t = ((world_point.x - start.x) * dx + (world_point.y - start.y) * dy) / len2;
        let t = t.clamp(0.0, 1.0);
        let proj_x = start.x + dx * t;
        let proj_y = start.y + dy * t;
        let dist2 =
            (world_point.x - proj_x) * (world_point.x - proj_x) +
            (world_point.y - proj_y) * (world_point.y - proj_y);
        if dist2 < fallback_dist {
            fallback_dist = dist2;
            fallback_index = Some(idx);
        }
    }

    match fallback_index {
        Some(index) => Ok(index),
        None => anyhow::bail!("wall path has no valid segments"),
    }
}

fn wall_type(element: &BimElement) -> WallType {
    match element.parameters.get("WallType") {
        Some(ParameterValue::Text(value)) if value == "Polyline" => WallType::Polyline,
        _ => WallType::Segment,
    }
}

fn wall_thickness_height(element: &BimElement) -> Result<(f64, f64)> {
    let thickness = read_number(element, "Thickness")?;
    let height = read_number(element, "Height")?;
    if thickness <= 0.0 {
        anyhow::bail!("wall thickness is too small");
    }
    if height <= 0.0 {
        anyhow::bail!("wall height is too small");
    }
    Ok((thickness, height))
}

fn wall_path_points(element: &BimElement) -> Result<Vec<Point3>> {
    let path = match element.parameters.get("Path") {
        Some(ParameterValue::Text(value)) => value.trim(),
        _ => anyhow::bail!("wall path is missing"),
    };
    if path.is_empty() {
        anyhow::bail!("wall path is empty");
    }

    let mut points = Vec::new();
    for (idx, chunk) in path.split(';').enumerate() {
        let mut parts = chunk.split(',');
        let x_str = parts
            .next()
            .ok_or_else(|| anyhow::anyhow!("wall path point {idx} is invalid"))?;
        let y_str = parts
            .next()
            .ok_or_else(|| anyhow::anyhow!("wall path point {idx} is invalid"))?;
        let z_str = parts
            .next()
            .ok_or_else(|| anyhow::anyhow!("wall path point {idx} is invalid"))?;
        if parts.next().is_some() {
            anyhow::bail!("wall path point {idx} has too many components");
        }
        let x: f64 = x_str
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("wall path point {idx} has invalid X"))?;
        let y: f64 = y_str
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("wall path point {idx} has invalid Y"))?;
        let z: f64 = z_str
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("wall path point {idx} has invalid Z"))?;
        points.push(Point3::new(x, y, z));
    }

    if points.len() < 2 {
        anyhow::bail!("wall path needs at least 2 points");
    }
    if let Some(ParameterValue::Integer(value)) = element.parameters.get("PointCount") {
        if *value > 0 && *value as usize != points.len() {
            anyhow::bail!("wall path point count mismatch");
        }
    }
    Ok(points)
}

fn wall_polyline_data(element: &BimElement) -> Result<WallPolyline> {
    let (thickness, height) = wall_thickness_height(element)?;
    let points = wall_path_points(element)?;
    Ok(WallPolyline {
        points,
        thickness,
        height,
    })
}

fn wall_segment_data(element: &BimElement, segment: Option<usize>) -> Result<WallData> {
    let (start, end) = if let Some(segment) = segment {
        let points = wall_path_points(element)?;
        if segment + 1 >= points.len() {
            anyhow::bail!("wall segment index is out of range");
        }
        (points[segment], points[segment + 1])
    } else {
        (
            Point3::new(
                read_number(element, "StartX")?,
                read_number(element, "StartY")?,
                read_number(element, "StartZ")?,
            ),
            Point3::new(
                read_number(element, "EndX")?,
                read_number(element, "EndY")?,
                read_number(element, "EndZ")?,
            ),
        )
    };

    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = (dx * dx + dy * dy).sqrt();
    let thickness = read_number(element, "Thickness")?;
    let height = read_number(element, "Height")?;
    if length <= 0.0 {
        anyhow::bail!("wall length is too small");
    }
    if thickness <= 0.0 {
        anyhow::bail!("wall thickness is too small");
    }
    if height <= 0.0 {
        anyhow::bail!("wall height is too small");
    }
    let angle = dy.atan2(dx);
    Ok(WallData {
        start,
        length,
        thickness,
        height,
        angle,
    })
}

fn wall_segment_from_points(
    points: &[Point3],
    thickness: f64,
    height: f64,
    segment: usize,
) -> Result<WallData> {
    if points.len() < 2 {
        anyhow::bail!("wall path needs at least 2 points");
    }
    if segment + 1 >= points.len() {
        anyhow::bail!("wall segment index is out of range");
    }
    let start = points[segment];
    let end = points[segment + 1];
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = (dx * dx + dy * dy).sqrt();
    if length <= 0.0 {
        anyhow::bail!("wall segment length is too small");
    }
    let angle = dy.atan2(dx);
    Ok(WallData {
        start,
        length,
        thickness,
        height,
        angle,
    })
}

fn wall_segment_from_points_with_overlap(
    points: &[Point3],
    thickness: f64,
    height: f64,
    segment: usize,
    start_overlap: f64,
    end_overlap: f64,
) -> Result<WallData> {
    if points.len() < 2 {
        anyhow::bail!("wall path needs at least 2 points");
    }
    if segment + 1 >= points.len() {
        anyhow::bail!("wall segment index is out of range");
    }
    let start = points[segment];
    let end = points[segment + 1];
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = (dx * dx + dy * dy).sqrt();
    if length <= 0.0 {
        anyhow::bail!("wall segment length is too small");
    }
    let dir_x = dx / length;
    let dir_y = dy / length;
    let start = Point3::new(
        start.x - dir_x * start_overlap,
        start.y - dir_y * start_overlap,
        start.z,
    );
    let length = length + start_overlap + end_overlap;
    let angle = dy.atan2(dx);
    Ok(WallData {
        start,
        length,
        thickness,
        height,
        angle,
    })
}

fn wall_segment_for_opening(element: &BimElement, opening_index: usize) -> Result<WallData> {
    match wall_type(element) {
        WallType::Segment => wall_segment_data(element, None),
        WallType::Polyline => {
            let segment = opening_segment_from_wall(element, opening_index)?;
            wall_segment_data(element, Some(segment))
        }
    }
}

fn opening_margin(thickness: f64) -> f64 {
    (thickness * 0.02).max(1.0)
}

fn join_overlap(length: f64, thickness: f64) -> f64 {
    if length <= 0.0 {
        return 0.0;
    }
    let base = (thickness * 0.1).max(opening_margin(thickness));
    base.min(length * 0.2)
}

fn build_opening_solid(wall: &WallData, data: &OpeningData) -> Result<Solid> {
    let half_width = data.width * 0.5;
    let half_height = data.height * 0.5;
    let highlight_offset = opening_margin(wall.thickness);
    let visual_thickness = wall.thickness + highlight_offset * 2.0;
    let mut opening = SolidBuilder::box_solid(data.width, visual_thickness, data.height)
        .context("failed to build opening solid")?;
    opening = builder::translated(
        &opening,
        Vector3::new(
            data.center_x - half_width,
            -visual_thickness * 0.5,
            data.center_z - half_height,
        ),
    );
    opening = builder::rotated(
        &opening,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::unit_z(),
        Rad(wall.angle),
    );
    Ok(builder::translated(
        &opening,
        Vector3::new(wall.start.x, wall.start.y, wall.start.z),
    ))
}

fn build_opening_tool_solid(wall: &WallData, data: &OpeningData) -> Result<Solid> {
    let half_width = data.width * 0.5;
    let half_height = data.height * 0.5;
    let overcut = (wall.thickness * 0.25).max(DEFAULT_SHAPEOPS_TOLERANCE * 4.0);
    let tool_thickness = wall.thickness + overcut * 2.0;
    let mut opening = SolidBuilder::box_solid(data.width, tool_thickness, data.height)
        .context("failed to build opening tool")?;
    opening = builder::translated(
        &opening,
        Vector3::new(
            data.center_x - half_width,
            -tool_thickness * 0.5,
            data.center_z - half_height,
        ),
    );
    opening = builder::rotated(
        &opening,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::unit_z(),
        Rad(wall.angle),
    );
    Ok(builder::translated(
        &opening,
        Vector3::new(wall.start.x, wall.start.y, wall.start.z),
    ))
}

fn build_polyline_wall_with_openings(
    points: &[Point3],
    thickness: f64,
    height: f64,
    openings: &[PolylineOpening],
    tol: f64,
) -> Result<Solid> {
    let offsets = wall_offset_paths(points, thickness, tol)
        .context("failed to compute wall offsets")?;
    let left = offsets.left;
    let right = offsets.right;
    let base_z = offsets.base_z;
    let eps = 1.0e-6;
    let mut shells = Vec::new();

    let segment_count = points.len().saturating_sub(1);
    for segment in 0..segment_count {
        let outer = [
            left[segment],
            left[segment + 1],
            right[segment + 1],
            right[segment],
        ];
        let wall = wall_segment_from_points(points, thickness, height, segment)?;
        if openings_debug_enabled() {
            eprintln!(
                "[opening-debug] segment={} outer={:?}",
                segment, outer
            );
        }

        let mut opening_spans: Vec<(f64, f64, [Point3; 4])> = Vec::new();
        for opening in openings.iter().filter(|o| o.segment == segment) {
            let half_height = opening.data.height * 0.5;
            let min_z = (opening.data.center_z - half_height).max(0.0);
            let max_z = (opening.data.center_z + half_height).min(height);
            if max_z - min_z <= eps {
                continue;
            }
            let rect = opening_rect_points(
                &wall,
                opening.data.center_x,
                opening.data.width,
                thickness,
                0.0,
                base_z,
            );
            if openings_debug_enabled() {
                eprintln!(
                    "[opening-debug] segment={} opening z=({:.3},{:.3}) rect={:?}",
                    segment, min_z, max_z, rect
                );
            }
            opening_spans.push((min_z, max_z, rect));
        }

        if opening_spans.is_empty() {
            let solid = extrude_band(&outer, &[], 0.0, height)?;
            shells.extend(solid.into_boundaries());
            continue;
        }

        let mut breaks = Vec::with_capacity(2 + opening_spans.len() * 2);
        breaks.push(0.0);
        breaks.push(height);
        for (min_z, max_z, _) in &opening_spans {
            breaks.push(*min_z);
            breaks.push(*max_z);
        }
        breaks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        breaks.dedup_by(|a, b| (*a - *b).abs() <= eps);

        for window in breaks.windows(2) {
            let z0 = window[0];
            let z1 = window[1];
            let band = z1 - z0;
            if band <= eps {
                continue;
            }
            let mut holes: Vec<[Point3; 4]> = Vec::new();
            for (min_z, max_z, rect) in &opening_spans {
                if *min_z <= z0 + eps && *max_z >= z1 - eps {
                    holes.push(*rect);
                }
            }
            if openings_debug_enabled() {
                eprintln!(
                    "[opening-debug] segment={} band z=({:.3},{:.3}) holes={}",
                    segment,
                    z0,
                    z1,
                    holes.len()
                );
            }
            let solid = extrude_band(&outer, &holes, z0, band)?;
            shells.extend(solid.into_boundaries());
        }
    }

    Ok(Solid::new_unchecked(shells))
}

fn build_polyline_wall_with_openings_outline(
    points: &[Point3],
    outline: &[Point3],
    thickness: f64,
    height: f64,
    openings: &[PolylineOpening],
) -> Result<Solid> {
    if outline.len() < 3 {
        anyhow::bail!("wall outline is too small");
    }
    let base_z = outline.first().map(|p| p.z).unwrap_or(0.0);
    let eps = 1.0e-6;
    let mut holes: Vec<(f64, f64, [Point3; 4])> = Vec::new();
    for opening in openings {
        let wall = wall_segment_from_points(points, thickness, height, opening.segment)?;
        let half_height = opening.data.height * 0.5;
        let min_z = (opening.data.center_z - half_height).max(0.0);
        let max_z = (opening.data.center_z + half_height).min(height);
        if max_z - min_z <= eps {
            continue;
        }
        let rect = opening_rect_points(
            &wall,
            opening.data.center_x,
            opening.data.width,
            thickness,
            0.0,
            base_z,
        );
        holes.push((min_z, max_z, rect));
    }

    if holes.is_empty() {
        return Ok(wall_from_polyline(points, thickness, height, DEFAULT_SHAPEOPS_TOLERANCE)?);
    }

    let mut breaks = Vec::with_capacity(2 + holes.len() * 2);
    breaks.push(0.0);
    breaks.push(height);
    for (min_z, max_z, _) in &holes {
        breaks.push(*min_z);
        breaks.push(*max_z);
    }
    breaks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    breaks.dedup_by(|a, b| (*a - *b).abs() <= eps);

    let outer = oriented_points(outline, true);
    let mut shells = Vec::new();
    for window in breaks.windows(2) {
        let z0 = window[0];
        let z1 = window[1];
        let band = z1 - z0;
        if band <= eps {
            continue;
        }
        let mut band_holes: Vec<[Point3; 4]> = Vec::new();
        for (min_z, max_z, rect) in &holes {
            if *min_z <= z0 + eps && *max_z >= z1 - eps {
                band_holes.push(*rect);
            }
        }
        let solid = extrude_band_outline(&outer, &band_holes, z0, band)?;
        shells.extend(solid.into_boundaries());
    }

    if shells.is_empty() {
        anyhow::bail!("wall shells are empty");
    }

    Ok(Solid::new_unchecked(shells))
}

fn build_polyline_wall_with_openings_boolean(
    points: &[Point3],
    thickness: f64,
    height: f64,
    openings: &[PolylineOpening],
) -> Result<Solid> {
    let mut base = wall_from_polyline(points, thickness, height, DEFAULT_SHAPEOPS_TOLERANCE)
        .context("failed to build wall polyline")?;
    if openings.is_empty() {
        return Ok(base);
    }
    if openings_debug_enabled() {
        eprintln!("[opening-debug] starting difference (polyline wall)");
    }
    for opening in openings {
        let wall = wall_segment_from_points(points, thickness, height, opening.segment)?;
        let tool = build_opening_tool_solid(&wall, &opening.data)?;
        base = difference_with_retry(&base, &tool)
            .context("failed to cut opening from polyline wall")?;
    }
    Ok(base)
}

fn extrude_band(
    outer: &[Point3; 4],
    holes: &[[Point3; 4]],
    z0: f64,
    height: f64,
) -> Result<Solid> {
    if height <= 0.0 {
        return Err(anyhow::anyhow!("band height is too small"));
    }
    let outer_pts = oriented_points(outer, true);
    let mut wires = Vec::with_capacity(1 + holes.len());
    wires.push(polygon_wire_from_points(&outer_pts, false));
    for rect in holes {
        let hole_pts = oriented_points(rect, false);
        wires.push(polygon_wire_from_points(&hole_pts, false));
    }
    let face = builder::try_attach_plane(wires).context("failed to build wall band")?;
    let solid = builder::tsweep(&face, Vector3::unit_z() * height);
    Ok(builder::translated(
        &solid,
        Vector3::new(0.0, 0.0, z0),
    ))
}

fn extrude_band_outline(
    outer: &[Point3],
    holes: &[[Point3; 4]],
    z0: f64,
    height: f64,
) -> Result<Solid> {
    if height <= 0.0 {
        return Err(anyhow::anyhow!("band height is too small"));
    }
    let mut wires = Vec::with_capacity(1 + holes.len());
    wires.push(polygon_wire_from_points(outer, false));
    for rect in holes {
        let hole_pts = oriented_points(rect, false);
        wires.push(polygon_wire_from_points(&hole_pts, false));
    }
    let face = builder::try_attach_plane(wires).context("failed to build wall band")?;
    let solid = builder::tsweep(&face, Vector3::unit_z() * height);
    Ok(builder::translated(&solid, Vector3::new(0.0, 0.0, z0)))
}

fn oriented_points(points: &[Point3], ccw: bool) -> Vec<Point3> {
    let area = polygon_area_xy(points);
    let is_ccw = area >= 0.0;
    if is_ccw == ccw {
        points.to_vec()
    } else {
        points.iter().rev().copied().collect()
    }
}

fn polygon_area_xy(points: &[Point3]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut area = 0.0;
    for i in 0..points.len() {
        let j = (i + 1) % points.len();
        area += points[i].x * points[j].y - points[j].x * points[i].y;
    }
    area * 0.5
}
fn union_segments(segments: &[Solid]) -> Result<Solid> {
    if segments.is_empty() {
        anyhow::bail!("no segments to merge");
    }
    let mut merged = segments[0].clone();
    for solid in segments.iter().skip(1) {
        merged = union_with_retry(&merged, solid)?;
    }
    Ok(merged)
}

fn union_with_retry(base: &Solid, tool: &Solid) -> Result<Solid> {
    let base_tol = DEFAULT_SHAPEOPS_TOLERANCE;
    let tolerances = [
        base_tol * 0.02,
        base_tol * 0.05,
        base_tol * 0.1,
        base_tol * 0.25,
        base_tol * 0.5,
        base_tol,
        base_tol * 2.0,
        base_tol * 4.0,
    ];
    let mut last_error: Option<anyhow::Error> = None;
    for &tol in &tolerances {
        if tol <= 0.0 {
            continue;
        }
        match union(base, tool, tol) {
            Ok(solid) => return Ok(solid),
            Err(err) => last_error = Some(anyhow::anyhow!(err)),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("boolean union failed")))
}

fn difference_with_retry(base: &Solid, tool: &Solid) -> Result<Solid> {
    let base_tol = DEFAULT_SHAPEOPS_TOLERANCE;
    let tolerances = [
        base_tol * 0.02,
        base_tol * 0.05,
        base_tol * 0.1,
        base_tol * 0.25,
        base_tol * 0.5,
        base_tol,
        base_tol * 2.0,
        base_tol * 4.0,
    ];
    let mut last_error: Option<anyhow::Error> = None;
    let debug = openings_debug_enabled();
    for &tol in &tolerances {
        if tol <= 0.0 {
            continue;
        }
        let start = if debug { Some(std::time::Instant::now()) } else { None };
        match difference(base, tool, tol) {
            Ok(solid) => {
                if let Some(start) = start {
                    eprintln!(
                        "[opening-debug] difference ok tol={:.6} dt_ms={}",
                        tol,
                        start.elapsed().as_millis()
                    );
                }
                return Ok(solid);
            }
            Err(err) => {
                if let Some(start) = start {
                    eprintln!(
                        "[opening-debug] difference fail tol={:.6} dt_ms={}",
                        tol,
                        start.elapsed().as_millis()
                    );
                }
                last_error = Some(anyhow::anyhow!(err))
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("boolean difference failed")))
}

fn openings_debug_enabled() -> bool {
    std::env::var("CRYXTAL_OPENING_DEBUG")
        .ok()
        .map(|v| v == "1")
        .unwrap_or(false)
}


fn collect_openings(
    element: &mut BimElement,
    length: f64,
    wall_height: f64,
    margin: f64,
) -> Result<Vec<OpeningRect>> {
    let count = opening_count(element);

    let mut openings = Vec::with_capacity(count);
    let mut updates = Vec::new();

    for index in 1..=count {
        let prefix = format!("Opening{index}");
        let width_key = format!("{prefix}Width");
        let height_key = format!("{prefix}Height");
        let center_x_key = format!("{prefix}CenterX");
        let center_z_key = format!("{prefix}CenterZ");

        let orig_width = read_number(element, &width_key)?;
        let orig_height = read_number(element, &height_key)?;
        let center_x = read_number(element, &center_x_key)?;
        let center_z = read_number(element, &center_z_key)?;

        let max_width = (length - margin * 2.0).max(0.0);
        let max_height = (wall_height - margin * 2.0).max(0.0);
        let width = orig_width.min(max_width);
        let height = orig_height.min(max_height);
        if width <= 0.0 || height <= 0.0 {
            anyhow::bail!("opening {index} is too large for wall");
        }

        let half_width = width * 0.5;
        let half_height = height * 0.5;
        let adj_center_x =
            center_x.clamp(half_width + margin, length - half_width - margin);
        let min_center_z = half_height;
        let max_center_z = (wall_height - half_height - margin).max(min_center_z);
        let adj_center_z = center_z.clamp(min_center_z, max_center_z);

        if (width - orig_width).abs() > f64::EPSILON {
            updates.push((width_key, ParameterValue::Number(width)));
        }
        if (height - orig_height).abs() > f64::EPSILON {
            updates.push((height_key, ParameterValue::Number(height)));
        }
        if (adj_center_x - center_x).abs() > f64::EPSILON {
            updates.push((center_x_key, ParameterValue::Number(adj_center_x)));
        }
        if (adj_center_z - center_z).abs() > f64::EPSILON {
            updates.push((center_z_key, ParameterValue::Number(adj_center_z)));
        }

        let min_z = (adj_center_z - half_height).max(0.0);
        let max_z = adj_center_z + half_height;
        openings.push(OpeningRect {
            min_x: adj_center_x - half_width,
            max_x: adj_center_x + half_width,
            min_z,
            max_z,
            cut_bottom: min_z <= 1.0e-6,
        });
    }

    for (key, value) in updates {
        element.insert_parameter(key, value);
    }

    Ok(openings)
}

fn ensure_openings_do_not_overlap(openings: &[OpeningRect]) -> Result<()> {
    for (idx, opening) in openings.iter().enumerate() {
        for other in openings.iter().skip(idx + 1) {
            let overlap_x = opening.min_x < other.max_x && other.min_x < opening.max_x;
            let overlap_z = opening.min_z < other.max_z && other.min_z < opening.max_z;
            if overlap_x && overlap_z {
                anyhow::bail!("openings overlap");
            }
        }
    }
    Ok(())
}

fn collect_polyline_openings(
    element: &mut BimElement,
    points: &[Point3],
    thickness: f64,
    wall_height: f64,
    margin: f64,
    outline: &[Point3],
) -> Result<Vec<PolylineOpening>> {
    let count = opening_count(element);

    let mut openings = Vec::with_capacity(count);
    let mut updates = Vec::new();
    let cut_over = 0.0;
    let base_z = match outline.first() {
        Some(point) => point.z,
        None => anyhow::bail!("wall outline is empty"),
    };
    let adjust_overcut = -(DEFAULT_SHAPEOPS_TOLERANCE * 0.5).min(thickness * 0.25);

    for index in 1..=count {
        let prefix = format!("Opening{index}");
        let width_key = format!("{prefix}Width");
        let height_key = format!("{prefix}Height");
        let center_x_key = format!("{prefix}CenterX");
        let center_z_key = format!("{prefix}CenterZ");

        let orig_width = read_number(element, &width_key)?;
        let orig_height = read_number(element, &height_key)?;
        let center_x = read_number(element, &center_x_key)?;
        let center_z = read_number(element, &center_z_key)?;
        let segment = opening_segment_from_wall(element, index)?;

        let wall = wall_segment_from_points(points, thickness, wall_height, segment)?;
        if wall.length <= margin * 2.0 {
            anyhow::bail!("wall segment is too small for opening");
        }

        let max_width = (wall.length - (margin + cut_over) * 2.0).max(0.0);
        let max_height = (wall.height - (margin + cut_over) * 2.0).max(0.0);
        let width = orig_width.min(max_width);
        let height = orig_height.min(max_height);
        if width <= 0.0 || height <= 0.0 {
            anyhow::bail!("opening {index} is too large for wall segment");
        }

        let half_width = width * 0.5;
        let half_height = height * 0.5;
        let adj_center_x = center_x.clamp(
            half_width + margin + cut_over,
            wall.length - half_width - margin - cut_over,
        );
        let min_center_z = half_height + cut_over;
        let max_center_z = (wall.height - half_height - margin - cut_over).max(min_center_z);
        let adj_center_z = center_z.clamp(min_center_z, max_center_z);
        let adj_center_x = adjust_opening_center_to_outline(
            &wall,
            adj_center_x,
            width,
            thickness,
            outline,
            adjust_overcut,
            base_z,
        )?;

        if (width - orig_width).abs() > f64::EPSILON {
            updates.push((width_key, ParameterValue::Number(width)));
        }
        if (height - orig_height).abs() > f64::EPSILON {
            updates.push((height_key, ParameterValue::Number(height)));
        }
        if (adj_center_x - center_x).abs() > f64::EPSILON {
            updates.push((center_x_key, ParameterValue::Number(adj_center_x)));
        }
        if (adj_center_z - center_z).abs() > f64::EPSILON {
            updates.push((center_z_key, ParameterValue::Number(adj_center_z)));
        }

        openings.push(PolylineOpening {
            segment,
            data: OpeningData {
                index,
                width,
                height,
                center_x: adj_center_x,
                center_z: adj_center_z,
            },
        });
    }

    for (key, value) in updates {
        element.insert_parameter(key, value);
    }

    Ok(openings)
}

fn ensure_polyline_openings_do_not_overlap(openings: &[PolylineOpening]) -> Result<()> {
    for (idx, opening) in openings.iter().enumerate() {
        for other in openings.iter().skip(idx + 1) {
            if opening.segment != other.segment {
                continue;
            }
            let a = &opening.data;
            let b = &other.data;
            let a_min_x = a.center_x - a.width * 0.5;
            let a_max_x = a.center_x + a.width * 0.5;
            let b_min_x = b.center_x - b.width * 0.5;
            let b_max_x = b.center_x + b.width * 0.5;
            let overlap_x = a_min_x < b_max_x && b_min_x < a_max_x;
            let a_min_z = a.center_z - a.height * 0.5;
            let a_max_z = a.center_z + a.height * 0.5;
            let b_min_z = b.center_z - b.height * 0.5;
            let b_max_z = b.center_z + b.height * 0.5;
            let overlap_z = a_min_z < b_max_z && b_min_z < a_max_z;
            if overlap_x && overlap_z {
                anyhow::bail!("openings overlap");
            }
        }
    }
    Ok(())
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

fn adjust_opening_center_to_outline(
    wall: &WallData,
    center_x: f64,
    width: f64,
    thickness: f64,
    outline: &[Point3],
    overcut: f64,
    base_z: f64,
) -> Result<f64> {
    if opening_rect_inside_outline(
        wall,
        center_x,
        width,
        thickness,
        outline,
        overcut,
        base_z,
    ) {
        return Ok(center_x);
    }

    let target = wall.length * 0.5;
    if !opening_rect_inside_outline(
        wall,
        target,
        width,
        thickness,
        outline,
        overcut,
        base_z,
    ) {
        anyhow::bail!("opening is too close to the wall corner");
    }

    let mut start = center_x;
    let mut end = target;
    for _ in 0..24 {
        let mid = (start + end) * 0.5;
        if opening_rect_inside_outline(
            wall,
            mid,
            width,
            thickness,
            outline,
            overcut,
            base_z,
        ) {
            end = mid;
        } else {
            start = mid;
        }
    }

    Ok(end)
}

fn opening_rect_inside_outline(
    wall: &WallData,
    center_x: f64,
    width: f64,
    thickness: f64,
    outline: &[Point3],
    overcut: f64,
    base_z: f64,
) -> bool {
    let rect = opening_rect_points(wall, center_x, width, thickness, overcut, base_z);
    rect_inside_outline(outline, &rect, 1.0e-6)
}

fn opening_rect_points(
    wall: &WallData,
    center_x: f64,
    width: f64,
    thickness: f64,
    overcut: f64,
    base_z: f64,
) -> [Point3; 4] {
    let angle = wall.angle;
    let dir = Vec2::new(angle.cos(), angle.sin());
    let norm = Vec2::new(-dir.y, dir.x);
    let half_width = width * 0.5 + overcut;
    let half_thick = thickness * 0.5 + overcut;
    let center = Vec2::new(
        wall.start.x + dir.x * center_x,
        wall.start.y + dir.y * center_x,
    );
    let to_point = |dx: f64, dy: f64| -> Point3 {
        let offset = dir * dx + norm * dy;
        Point3::new(center.x + offset.x, center.y + offset.y, base_z)
    };

    [
        to_point(-half_width, -half_thick),
        to_point(-half_width, half_thick),
        to_point(half_width, half_thick),
        to_point(half_width, -half_thick),
    ]
}

fn rect_inside_outline(outline: &[Point3], rect: &[Point3; 4], eps: f64) -> bool {
    if outline.len() < 3 {
        return false;
    }
    for point in rect {
        if !point_in_polygon(outline, *point, eps) {
            return false;
        }
    }

    let outline_len = outline.len();
    for i in 0..rect.len() {
        let a0 = Vec2::new(rect[i].x, rect[i].y);
        let a1 = Vec2::new(rect[(i + 1) % rect.len()].x, rect[(i + 1) % rect.len()].y);
        for j in 0..outline_len {
            let b0 = Vec2::new(outline[j].x, outline[j].y);
            let b1 = Vec2::new(
                outline[(j + 1) % outline_len].x,
                outline[(j + 1) % outline_len].y,
            );
            if segments_intersect(a0, a1, b0, b1, eps) {
                return false;
            }
        }
    }
    true
}

fn point_in_polygon(polygon: &[Point3], point: Point3, eps: f64) -> bool {
    let x = point.x;
    let y = point.y;
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let pi = polygon[i];
        let pj = polygon[j];
        let a = Vec2::new(pi.x, pi.y);
        let b = Vec2::new(pj.x, pj.y);
        let p = Vec2::new(x, y);
        if point_on_segment(a, b, p, eps) {
            return true;
        }
        let denom = pj.y - pi.y;
        if denom.abs() <= eps {
            j = i;
            continue;
        }
        let intersect = (pi.y > y) != (pj.y > y)
            && x < (pj.x - pi.x) * (y - pi.y) / denom + pi.x;
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn point_on_segment(a: Vec2, b: Vec2, p: Vec2, eps: f64) -> bool {
    let cross = orient(a, b, p).abs();
    if cross > eps {
        return false;
    }
    let min_x = a.x.min(b.x) - eps;
    let max_x = a.x.max(b.x) + eps;
    let min_y = a.y.min(b.y) - eps;
    let max_y = a.y.max(b.y) + eps;
    p.x >= min_x && p.x <= max_x && p.y >= min_y && p.y <= max_y
}

fn segments_intersect(a0: Vec2, a1: Vec2, b0: Vec2, b1: Vec2, eps: f64) -> bool {
    let o1 = orient(a0, a1, b0);
    let o2 = orient(a0, a1, b1);
    let o3 = orient(b0, b1, a0);
    let o4 = orient(b0, b1, a1);

    if o1.abs() <= eps && point_on_segment(a0, a1, b0, eps) {
        return true;
    }
    if o2.abs() <= eps && point_on_segment(a0, a1, b1, eps) {
        return true;
    }
    if o3.abs() <= eps && point_on_segment(b0, b1, a0, eps) {
        return true;
    }
    if o4.abs() <= eps && point_on_segment(b0, b1, a1, eps) {
        return true;
    }

    (o1 > eps && o2 < -eps || o1 < -eps && o2 > eps)
        && (o3 > eps && o4 < -eps || o3 < -eps && o4 > eps)
}

fn orient(a: Vec2, b: Vec2, c: Vec2) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn build_wall_with_openings(
    start: Point3,
    length: f64,
    thickness: f64,
    wall_height: f64,
    angle: f64,
    openings: &[OpeningRect],
) -> Result<Solid> {
    let mut wires = Vec::with_capacity(1 + openings.len());
    let mut bottom_cuts = Vec::new();
    let mut holes = Vec::new();
    for opening in openings {
        if opening.cut_bottom {
            bottom_cuts.push(*opening);
        } else {
            holes.push(opening);
        }
    }

    if bottom_cuts.is_empty() {
        wires.push(rectangle_wire(0.0, 0.0, length, wall_height, false));
    } else {
        wires.push(outline_with_bottom_cuts(length, wall_height, &bottom_cuts));
    }

    for opening in holes {
        wires.push(rectangle_wire(
            opening.min_x,
            opening.min_z,
            opening.max_x,
            opening.max_z,
            true,
        ));
    }

    let face = builder::try_attach_plane(wires).context("failed to build wall face")?;
    let solid = builder::tsweep(&face, Vector3::unit_y() * thickness);
    let solid = builder::translated(&solid, Vector3::new(0.0, -thickness * 0.5, 0.0));
    let solid = builder::rotated(
        &solid,
        Point3::new(0.0, 0.0, 0.0),
        Vector3::unit_z(),
        Rad(angle),
    );
    Ok(builder::translated(
        &solid,
        Vector3::new(start.x, start.y, start.z),
    ))
}

fn outline_with_bottom_cuts(length: f64, wall_height: f64, cuts: &[OpeningRect]) -> Wire {
    let mut cuts = cuts.to_vec();
    cuts.sort_by(|a, b| {
        b.max_x
            .partial_cmp(&a.max_x)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut points = Vec::new();
    points.push((0.0, wall_height));
    points.push((length, wall_height));
    points.push((length, 0.0));

    let mut cursor_x = length;
    for cut in cuts {
        if cut.max_x < cursor_x - 1.0e-6 {
            points.push((cut.max_x, 0.0));
        }
        points.push((cut.max_x, cut.max_z));
        points.push((cut.min_x, cut.max_z));
        points.push((cut.min_x, 0.0));
        cursor_x = cut.min_x;
    }

    if cursor_x > 1.0e-6 {
        points.push((0.0, 0.0));
    }

    polygon_wire(&points)
}

fn rectangle_wire(
    min_x: f64,
    min_z: f64,
    max_x: f64,
    max_z: f64,
    reverse: bool,
) -> Wire {
    let points = if reverse {
        [
            (min_x, min_z),
            (max_x, min_z),
            (max_x, max_z),
            (min_x, max_z),
        ]
    } else {
        [
            (min_x, min_z),
            (min_x, max_z),
            (max_x, max_z),
            (max_x, min_z),
        ]
    };

    let vertices = points.map(|(x, z)| builder::vertex(Point3::new(x, 0.0, z)));
    let edges = vec![
        builder::line(&vertices[0], &vertices[1]),
        builder::line(&vertices[1], &vertices[2]),
        builder::line(&vertices[2], &vertices[3]),
        builder::line(&vertices[3], &vertices[0]),
    ];
    edges.into()
}

fn polygon_wire(points: &[(f64, f64)]) -> Wire {
    let vertices: Vec<_> = points
        .iter()
        .map(|(x, z)| builder::vertex(Point3::new(*x, 0.0, *z)))
        .collect();
    let mut edges = Vec::with_capacity(points.len());
    for idx in 0..points.len() {
        let next = (idx + 1) % points.len();
        edges.push(builder::line(&vertices[idx], &vertices[next]));
    }
    edges.into()
}

fn solid_bounds(solid: &Solid) -> Option<(Point3, Point3)> {
    let mut min = None::<Point3>;
    let mut max = None::<Point3>;
    for shell in solid.boundaries() {
        for vertex in shell.vertex_iter() {
            let p = vertex.point();
            match (min.as_ref(), max.as_ref()) {
                (Some(min_pt), Some(max_pt)) => {
                    min = Some(Point3::new(
                        min_pt.x.min(p.x),
                        min_pt.y.min(p.y),
                        min_pt.z.min(p.z),
                    ));
                    max = Some(Point3::new(
                        max_pt.x.max(p.x),
                        max_pt.y.max(p.y),
                        max_pt.z.max(p.z),
                    ));
                }
                _ => {
                    min = Some(p);
                    max = Some(p);
                }
            }
        }
    }
    match (min, max) {
        (Some(min), Some(max)) => Some((min, max)),
        _ => None,
    }
}

fn polygon_wire_from_points(points: &[Point3], reverse: bool) -> Wire {
    if points.is_empty() {
        return Wire::new();
    }
    let iter: Box<dyn Iterator<Item = &Point3>> = if reverse {
        Box::new(points.iter().rev())
    } else {
        Box::new(points.iter())
    };
    let vertices: Vec<_> = iter
        .map(|p| builder::vertex(Point3::new(p.x, p.y, p.z)))
        .collect();
    let mut edges = Vec::with_capacity(vertices.len());
    for idx in 0..vertices.len() {
        let next = (idx + 1) % vertices.len();
        edges.push(builder::line(&vertices[idx], &vertices[next]));
    }
    edges.into()
}

fn read_number(element: &BimElement, key: &str) -> Result<f64> {
    match element.parameters.get(key) {
        Some(ParameterValue::Number(value)) => Ok(*value),
        _ => anyhow::bail!("missing or invalid wall parameter: {key}"),
    }
}

fn world_to_wall_local(point: Point3, start: Point3, angle: f64) -> Point3 {
    let dx = point.x - start.x;
    let dy = point.y - start.y;
    let cos = angle.cos();
    let sin = angle.sin();
    Point3::new(
        dx * cos + dy * sin,
        -dx * sin + dy * cos,
        point.z - start.z,
    )
}
