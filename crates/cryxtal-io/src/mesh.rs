use anyhow::{Context, Result, bail};
use cryxtal_topology::{Point3, Solid};
use std::fs::File;
use std::path::Path;
use truck_meshalgo::prelude::*;
use truck_polymesh::{PolygonMesh, obj};

pub const DEFAULT_TESSELLATION_TOLERANCE: f64 = 0.5;

pub fn triangulate_solid(solid: &Solid, tol: f64) -> PolygonMesh {
    let mut mesh = solid.triangulation(tol).to_polygon();
    mesh.add_naive_normals(true);
    mesh.put_together_same_attrs(truck_base::tolerance::TOLERANCE);
    mesh.remove_unused_attrs();
    mesh
}

/// Извлекает B-Rep рёбра из Solid для wireframe отображения.
/// Возвращает пары точек (start, end) для каждого ребра.
pub fn extract_brep_edges(solid: &Solid, tol: f64) -> Vec<(Point3, Point3)> {
    use std::ops::Bound;

    let mut edges = Vec::new();

    for shell in solid.boundaries() {
        for face in shell.face_iter() {
            for wire in face.boundaries() {
                for edge in wire.edge_iter() {
                    let curve = edge.oriented_curve();
                    // Получаем параметрический диапазон кривой
                    let range = curve.parameter_range();
                    let start_t = match range.0 {
                        Bound::Included(t) | Bound::Excluded(t) => t,
                        Bound::Unbounded => 0.0,
                    };
                    let end_t = match range.1 {
                        Bound::Included(t) | Bound::Excluded(t) => t,
                        Bound::Unbounded => 1.0,
                    };

                    // Сэмплируем кривую для получения полилинии
                    let length = end_t - start_t;
                    if length <= 0.0 {
                        continue;
                    }
                    let steps = (length / tol).ceil().max(1.0) as usize;
                    let steps = steps.min(100); // Ограничиваем для производительности

                    for i in 0..steps {
                        let t0 = start_t + length * (i as f64) / (steps as f64);
                        let t1 = start_t + length * ((i + 1) as f64) / (steps as f64);
                        let p0 = curve.subs(t0);
                        let p1 = curve.subs(t1);
                        edges.push((p0, p1));
                    }
                }
            }
        }
    }

    edges
}

pub fn export_obj(solid: &Solid, path: impl AsRef<Path>, tol: f64) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create output directory {}", parent.display()))?;
    }

    let mesh = triangulate_solid(solid, tol);
    if mesh.positions().is_empty() {
        bail!("triangulation produced empty mesh");
    }

    let file = File::create(path).with_context(|| format!("create OBJ file {}", path.display()))?;
    obj::write(&mesh, file).with_context(|| format!("write OBJ file {}", path.display()))?;
    Ok(())
}
