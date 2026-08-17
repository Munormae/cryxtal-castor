use crate::viewer::ViewerMesh;

const WALL_EDGE_ANGLE_DEG: f64 = 55.0;

pub(super) fn tune_wall_wireframe(mesh: &mut ViewerMesh) {
    mesh.edges = mesh.edges_with_angle_threshold(WALL_EDGE_ANGLE_DEG);
}
