//! Project a textured unit sphere into egui's existing GPU mesh pipeline.
use egui::{Color32, Mesh, Rect, TextureId, Vec2, pos2, vec2};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

pub struct Camera {
    pub yaw: f32,
    pitch: f32,
    pub fov: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { yaw: 0., pitch: 0., fov: 90. }
    }
}

impl Camera {
    /// Keep looking at the same compass direction as the camera platform turns.
    pub fn reorient(&mut self, from: f64, to: f64) {
        self.yaw = (self.yaw + (from - to).to_radians() as f32).rem_euclid(TAU);
    }

    fn drag(&mut self, delta: Vec2, width: f32) {
        let scale = 2. * (self.fov.to_radians() / 2.).tan() / width;
        self.yaw = (self.yaw - delta.x * scale).rem_euclid(TAU);
        self.pitch = (self.pitch + delta.y * scale).clamp(-FRAC_PI_2, FRAC_PI_2);
    }

    pub fn show(&mut self, ui: &mut egui::Ui, texture: TextureId, translate: fn(&str) -> &str) {
        let width = ui.available_width().clamp(1., 960.);
        let (area, response) = ui.allocate_exact_size(vec2(width, width * 0.625), egui::Sense::drag());
        if response.dragged() {
            self.drag(response.drag_delta(), width);
        }
        if response.hovered() {
            let scroll = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
            self.fov = (self.fov * (-scroll * 0.003).exp()).clamp(25., 110.);
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Slider::new(&mut self.fov, 25.0..=110.).suffix("°").text(translate("Field of view")));
            if ui.button(translate("Reset view")).clicked() {
                *self = Self::default();
            }
        });
        ui.painter_at(area).add(self.mesh(area, texture));
    }

    fn mesh(&self, area: Rect, texture: TextureId) -> Mesh {
        // Duplicate the longitude seam so triangles never interpolate across the photo.
        const N: usize = 96;
        const STRIDE: usize = N * 2 + 1;
        let mut mesh = Mesh::with_texture(texture);
        let focal = area.width() / (2. * (self.fov.to_radians() / 2.).tan());
        let (sp, cp) = self.pitch.sin_cos();
        let columns = std::array::from_fn::<_, STRIDE, _>(|i| {
            let u = i as f32 / (2 * N) as f32;
            let (x, z) = ((u - 0.5) * TAU - self.yaw).sin_cos();
            (u, x, z)
        });
        let mut prev = [false; STRIDE];
        for j in 0..=N {
            let v = j as f32 / N as f32;
            let (y, r) = ((0.5 - v) * PI).sin_cos();
            let mut above_left = false;
            for (i, &(u, x, z)) in columns.iter().enumerate() {
                let depth = sp * y + cp * r * z;
                // At the widest FOV even the viewport corners have depth > 0.5.
                // Discard cells near or behind the camera before dividing.
                let front = depth > 0.35;
                let visible = front && above_left && prev[i] && prev[i.saturating_sub(1)];
                above_left = prev[i];
                prev[i] = front;
                let pos = if front { area.center() + vec2(r * x, sp * r * z - cp * y) * (focal / depth) } else { area.center() };
                let k = mesh.vertices.len() as u32;
                mesh.vertices.push(egui::epaint::Vertex { pos, uv: pos2(u, v), color: Color32::WHITE });
                if visible {
                    let top = k - STRIDE as u32;
                    mesh.add_triangle(top - 1, top, k);
                    mesh.add_triangle(top - 1, k, k - 1);
                }
            }
        }
        mesh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sequence_turn_across_north_keeps_view() {
        let mut camera = Camera { yaw: 5_f32.to_radians(), pitch: 0.2, fov: 65. };
        camera.reorient(350., 10.);
        assert!((camera.yaw.to_degrees() - 345.).abs() < 0.001);
        assert_eq!((camera.pitch, camera.fov), (0.2, 65.));
    }

    #[test]
    fn drag_wraps_and_clamps() {
        let mut cam = Camera::default();
        cam.drag(vec2(10., 1000.), 400.);
        assert!((cam.yaw - (TAU - 0.05)).abs() < 0.001);
        assert_eq!(cam.pitch, FRAC_PI_2);
    }
    #[test]
    fn view_covers_centre_at_seam_and_poles() {
        let area = Rect::from_min_size(pos2(0., 0.), vec2(400., 250.));
        for (yaw, pitch, u, v) in [(0., 0., 0.5, 0.5), (PI, 0., 0., 0.5), (0., FRAC_PI_2, 0.5, 0.), (0., -FRAC_PI_2, 0.5, 1.)] {
            let mesh = Camera { yaw, pitch, fov: 110. }.mesh(area, TextureId::default());
            assert!(mesh.is_valid());
            assert!(mesh.indices.iter().any(|&i| {
                let vertex = &mesh.vertices[i as usize];
                vertex.uv == pos2(u, v) && vertex.pos.distance(area.center()) < 0.01
            }));
        }
    }
}
