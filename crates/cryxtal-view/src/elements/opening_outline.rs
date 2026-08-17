use cryxtal_bim::{BimCategory, BimElement, ParameterValue};
use cryxtal_topology::Point3;

pub fn opening_outline_points(
    opening: &BimElement,
    elements: &[BimElement],
) -> Option<[Point3; 4]> {
    if opening.category != BimCategory::Opening {
        return None;
    }

    let width = read_number(opening, "Width")?;
    let height = read_number(opening, "Height")?;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let center_x = read_number(opening, "CenterX")?;
    let center_z = read_number(opening, "CenterZ")?;
    let host = find_opening_host(opening, elements)?;
    let opening_index = opening_index(opening)?;
    let (start, end) = wall_segment_start_end(host, opening_index)?;

    let angle = (end.y - start.y).atan2(end.x - start.x);
    let cos = angle.cos();
    let sin = angle.sin();
    let half_width = width * 0.5;
    let half_height = height * 0.5;

    let local = [
        (center_x - half_width, center_z - half_height),
        (center_x - half_width, center_z + half_height),
        (center_x + half_width, center_z + half_height),
        (center_x + half_width, center_z - half_height),
    ];

    let to_world = |x: f64, z: f64| -> Point3 {
        let dx = x * cos;
        let dy = x * sin;
        Point3::new(start.x + dx, start.y + dy, start.z + z)
    };

    Some([
        to_world(local[0].0, local[0].1),
        to_world(local[1].0, local[1].1),
        to_world(local[2].0, local[2].1),
        to_world(local[3].0, local[3].1),
    ])
}

fn read_number(element: &BimElement, key: &str) -> Option<f64> {
    match element.parameters.get(key) {
        Some(ParameterValue::Number(value)) => Some(*value),
        _ => None,
    }
}

fn opening_index(opening: &BimElement) -> Option<usize> {
    match opening.parameters.get("OpeningIndex") {
        Some(ParameterValue::Integer(value)) if *value > 0 => Some(*value as usize),
        _ => None,
    }
}

fn wall_segment_start_end(host: &BimElement, opening_index: usize) -> Option<(Point3, Point3)> {
    let wall_type = match host.parameters.get("WallType") {
        Some(ParameterValue::Text(value)) if value == "Polyline" => "Polyline",
        _ => "Segment",
    };

    if wall_type == "Polyline" {
        let segment_key = format!("Opening{opening_index}Segment");
        let segment = match host.parameters.get(&segment_key) {
            Some(ParameterValue::Integer(value)) if *value >= 0 => *value as usize,
            _ => return None,
        };
        let points = wall_path_points(host)?;
        if segment + 1 >= points.len() {
            return None;
        }
        return Some((points[segment], points[segment + 1]));
    }

    let start = Point3::new(
        read_number(host, "StartX")?,
        read_number(host, "StartY")?,
        read_number(host, "StartZ")?,
    );
    let end = Point3::new(
        read_number(host, "EndX")?,
        read_number(host, "EndY")?,
        read_number(host, "EndZ")?,
    );
    Some((start, end))
}

fn wall_path_points(host: &BimElement) -> Option<Vec<Point3>> {
    let path = match host.parameters.get("Path") {
        Some(ParameterValue::Text(value)) => value.trim(),
        _ => return None,
    };
    if path.is_empty() {
        return None;
    }
    let mut points = Vec::new();
    for chunk in path.split(';') {
        let mut parts = chunk.split(',');
        let x: f64 = parts.next()?.trim().parse().ok()?;
        let y: f64 = parts.next()?.trim().parse().ok()?;
        let z: f64 = parts.next()?.trim().parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        points.push(Point3::new(x, y, z));
    }
    if points.len() < 2 {
        return None;
    }
    Some(points)
}

fn find_opening_host<'a>(opening: &BimElement, elements: &'a [BimElement]) -> Option<&'a BimElement> {
    if let Some(ParameterValue::Integer(value)) = opening.parameters.get("HostIndex") {
        if *value >= 0 {
            if let Some(host) = elements.get(*value as usize) {
                if host.category == BimCategory::Wall {
                    return Some(host);
                }
            }
        }
    }

    let guid = match opening.parameters.get("HostGuid") {
        Some(ParameterValue::Text(value)) => value.as_str(),
        _ => return None,
    };
    elements
        .iter()
        .find(|element| element.category == BimCategory::Wall && element.guid.to_string() == guid)
}
