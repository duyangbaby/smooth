//! Classic lamp effect. DWM owns the pictures. Each strip is clipped before its affine transform.
use super::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

pub struct Genie {
    pictures: Thumbs,
    window: Rect,
    icon: Rect,
}

fn ease(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

// The edge nearest the bar narrows first. The far edge follows as the whole window slides in.
fn band(window: Rect, icon: Rect, t: f32, row: f32) -> (f32, f32, f32) {
    let bottom = icon.cy() >= window.cy();
    let near = if bottom { row } else { 1.0 - row };
    let pinch = ease((t - 0.42 * (1.0 - near)) / 0.58);
    let travel = ease(t);
    let depth = window.h + (icon.h - window.h) * travel;
    let center = window.cy() + (icon.cy() - window.cy()) * travel;
    let width = window.w + (icon.w - window.w) * pinch;
    (window.cx() + (icon.cx() - window.cx()) * pinch, center + (row - 0.5) * depth, width)
}

impl Genie {
    pub fn new(host: isize, source: isize, window: Rect, icon: Rect) -> Option<Self> {
        let mut pictures = Thumbs::new(host);
        let probe = unsafe { DwmRegisterThumbnail(HWND(host as _), HWND(source as _)).ok()? };
        let size = unsafe { DwmQueryThumbnailSourceSize(probe) };
        let _ = unsafe { DwmUnregisterThumbnail(probe) };
        let size = size.ok()?;
        if size.cx < 64 || size.cy < 64 {
            return None;
        }
        let whole = rect(0.0, 0.0, size.cx as f32, size.cy as f32);
        let count = (size.cy / 12).clamp(16, 80);
        for i in 0..count {
            let p = pictures.add(source, whole, 0.0, true)?;
            pictures.shown.push(p);
            let page = pictures.shown.last()?.page.as_ref()?;
            let clip = D2D_RECT_F { left: 0.0, right: whole.w, top: (size.cy * i / count) as f32, bottom: (size.cy * (i + 1) / count) as f32 };
            unsafe { page.SetClip2(&clip).ok()? };
        }
        Some(Self { pictures, window, icon })
    }

    pub fn draw(&self, t: f32) -> Result<()> {
        let n = self.pictures.shown.len() as i32;
        for (i, p) in self.pictures.shown.iter().enumerate() {
            let h = p.fills.h as i32;
            let a = (h * i as i32 / n) as f32;
            let b = (h * (i as i32 + 1) / n) as f32;
            let (x0, y0, w0) = band(self.window, self.icon, t, a / p.fills.h);
            let (x1, y1, w1) = band(self.window, self.icon, t, b / p.fills.h);
            let shear = (x1 - x0) / (b - a);
            let width = (w0 + w1) * 0.5;
            let scale = (y1 - y0 + 0.7 * (4.0 * t * (1.0 - t))) / (b - a);
            let m = Matrix3x2 { M11: width / p.fills.w, M12: 0.0, M21: shear, M22: scale, M31: x0 - width * 0.5 - a * shear, M32: y0 - a * scale };
            unsafe { p.page.as_ref().unwrap().SetTransform2(&m)? };
        }
        unsafe { self.pictures.tree.as_ref().unwrap().dev.Commit() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn genie_starts_flat_and_converges_at_the_actual_icon() {
        let w = rect(10.0, 30.0, 900.0, 600.0);
        for icon in [rect(125.0, 800.0, 32.0, 32.0), rect(125.0, 0.0, 32.0, 32.0)] {
            assert_eq!(band(w, icon, 0.0, 0.0), (w.cx(), w.y, w.w));
            assert_eq!(band(w, icon, 1.0, 1.0), (icon.cx(), icon.bottom(), icon.w));
            let top = band(w, icon, 0.5, 0.0);
            let bottom = band(w, icon, 0.5, 1.0);
            assert!(top.1 < bottom.1);
            assert_eq!(bottom.2 < top.2, icon.cy() > w.cy());
        }
    }
}
