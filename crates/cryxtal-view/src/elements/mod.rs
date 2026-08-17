use anyhow::{Context, Result};
use cryxtal_base::Guid;
use cryxtal_bim::{BimCategory, BimElement, ParameterSet, ParameterValue};
use cryxtal_shapeops::{DEFAULT_SHAPEOPS_TOLERANCE, sanitize_polyline, wall_from_polyline};
use cryxtal_topology::SolidBuilder;
#[cfg(feature = "gui")]
use cryxtal_topology::Point3;

#[cfg(feature = "gui")]
mod wall_opening;
#[cfg(feature = "gui")]
mod opening_outline;
#[cfg(feature = "gui")]
mod rebar;
#[cfg(feature = "gui")]
pub use wall_opening::{
    apply_wall_opening, build_opening_element, opening_index_at_point,
    opening_horizontal_planes, rebuild_wall_from_openings, sync_opening_from_wall,
};
#[cfg(feature = "gui")]
pub use opening_outline::opening_outline_points;
#[cfg(feature = "gui")]
pub use rebar::{apply_rebar_edit, build_rebar_between_points, rebar_data};

pub fn build_box_element(
    width: f64,
    height: f64,
    depth: f64,
    name: Option<&str>,
) -> Result<BimElement> {
    let solid =
        SolidBuilder::box_solid(width, height, depth).context("failed to build box solid")?;

    let mut parameters = ParameterSet::new();
    parameters.insert("Width".to_string(), ParameterValue::Number(width));
    parameters.insert("Height".to_string(), ParameterValue::Number(height));
    parameters.insert("Depth".to_string(), ParameterValue::Number(depth));

    let element_name = match name {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => "Box".to_string(),
    };

    Ok(BimElement::new(
        Guid::new(),
        element_name,
        BimCategory::Generic,
        parameters,
        solid,
    ))
}

#[cfg(feature = "gui")]
pub fn build_wall_between_points(
    start: Point3,
    end: Point3,
    thickness: f64,
    height: f64,
    name: Option<&str>,
) -> Result<BimElement> {
    build_wall_from_points(&[start, end], thickness, height, name)
}

#[cfg(feature = "gui")]
pub fn build_wall_from_points(
    points: &[Point3],
    thickness: f64,
    height: f64,
    name: Option<&str>,
) -> Result<BimElement> {
    let points = sanitize_polyline(points, DEFAULT_SHAPEOPS_TOLERANCE);
    if points.len() < 2 {
        anyhow::bail!("wall needs at least 2 points");
    }

    let mut length = 0.0;
    for window in points.windows(2) {
        let dx = window[1].x - window[0].x;
        let dy = window[1].y - window[0].y;
        length += (dx * dx + dy * dy).sqrt();
    }
    if length <= 1.0e-6 {
        anyhow::bail!("wall length is too small");
    }

    let (solid, wall_type) = if points.len() == 2 {
        (
            SolidBuilder::wall_segment(points[0], points[1], thickness, height)
                .context("failed to build wall solid")?,
            "Segment",
        )
    } else {
        (
            wall_from_polyline(&points, thickness, height, DEFAULT_SHAPEOPS_TOLERANCE)
                .context("failed to build wall polyline")?,
            "Polyline",
        )
    };

    let start = points[0];
    let end = points[points.len() - 1];
    let mut parameters = ParameterSet::new();
    parameters.insert("WallType".to_string(), ParameterValue::Text(wall_type.to_string()));
    parameters.insert("Length".to_string(), ParameterValue::Number(length));
    parameters.insert("Thickness".to_string(), ParameterValue::Number(thickness));
    parameters.insert("Height".to_string(), ParameterValue::Number(height));
    parameters.insert("StartX".to_string(), ParameterValue::Number(start.x));
    parameters.insert("StartY".to_string(), ParameterValue::Number(start.y));
    parameters.insert("StartZ".to_string(), ParameterValue::Number(start.z));
    parameters.insert("EndX".to_string(), ParameterValue::Number(end.x));
    parameters.insert("EndY".to_string(), ParameterValue::Number(end.y));
    parameters.insert("EndZ".to_string(), ParameterValue::Number(end.z));
    if points.len() > 2 {
        parameters.insert(
            "PointCount".to_string(),
            ParameterValue::Integer(points.len() as i64),
        );
        parameters.insert(
            "Path".to_string(),
            ParameterValue::Text(serialize_points(&points)),
        );
    }

    let element_name = match name {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => "Wall".to_string(),
    };

    Ok(BimElement::new(
        Guid::new(),
        element_name,
        BimCategory::Wall,
        parameters,
        solid,
    ))
}

#[cfg(feature = "gui")]
fn serialize_points(points: &[Point3]) -> String {
    let mut out = String::new();
    for (idx, point) in points.iter().enumerate() {
        if idx > 0 {
            out.push(';');
        }
        out.push_str(&format!("{:.3},{:.3},{:.3}", point.x, point.y, point.z));
    }
    out
}
