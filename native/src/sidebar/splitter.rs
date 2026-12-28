use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

const HANDLE: usize = 12;
const CANVAS: usize = 96; // Winc 0.4 minimum embedded canvas height.

#[derive(Default)]
pub(super) struct Splitter {
    page_height: usize,
    ratio: Option<f64>,
    grab: Option<f64>,
    hover_until: Option<Instant>,
    painted_active: bool,
}

impl Splitter {
    pub fn resize(&mut self, height: &Value) -> bool {
        let Some(height) = height.as_f64().filter(|h| *h > 0.) else {
            return false;
        };
        let old = self.page_height;
        self.page_height = height.round() as usize;
        old != self.page_height
    }

    fn available(&self, file: bool) -> usize {
        // Reserve the tabs, toolbar, divider and the extra file-history row.
        let height = if self.page_height == 0 {
            700
        } else {
            self.page_height
        };
        // 30 px tabs + 12 px inset + 28 px search + 12 px gap + divider.
        let fixed = 30 + 12 + 28 + 12 + HANDLE + if file { 28 } else { 0 };
        height.saturating_sub(fixed).max(120)
    }

    pub fn top(&self, file: bool) -> usize {
        let available = self.available(file);
        let desired = (available as f64 * self.ratio.unwrap_or(0.5)).round() as usize;
        Self::bounded(desired, available)
    }

    fn bounded(height: usize, available: usize) -> usize {
        // Leave at least two revision rows and reserve room for the details.
        height.clamp(48, (available - (available / 3).min(156)).min(4096))
    }

    pub fn node(&self) -> Value {
        // Clip the canvas to one grip. Winc continues reporting pointer events
        // outside its bounds until the button is released.
        json!({"type":"box","maxHeight":HANDLE,"gap":0,"children":[{
            "type":"canvas","id":"history-split","height":CANVAS,"version":1,"hover":true,
            "formats":["rgbaBase64"],"label":t("log.resize")
        }]})
    }

    pub fn cancel(&mut self) {
        self.grab = None;
        self.hover_until = None;
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.hover_until
    }

    pub fn expire_hover(&mut self) -> Result<()> {
        self.hover_until = None;
        send(
            "winc/redrawCanvas",
            json!({"page":"svn","id":"history-split"}),
        )
    }

    fn input(&mut self, file: bool, events: &[Value]) -> bool {
        let top = self.top(file);
        let mut next = top as f64;
        // Events in one frame are all relative to the same divider position.
        for event in events {
            let y = event["y"].as_f64();
            match event["type"].as_str() {
                Some("down") if event["button"] == "left" => {
                    self.hover_until = None;
                    if event["clicks"] == 2 {
                        self.grab = None;
                        next = self.available(file) as f64 / 2.;
                    } else {
                        self.grab = y;
                    }
                }
                // Winc reports hover moves but no pointer-leave event.
                Some("move") if self.grab.is_none() => {
                    self.hover_until = Some(Instant::now() + std::time::Duration::from_millis(700));
                }
                Some("move" | "up") => {
                    if let (Some(origin), Some(y)) = (self.grab, y) {
                        next = top as f64 + y - origin;
                    }
                    if event["type"] == "up" {
                        self.cancel();
                    }
                }
                Some("cancel") => self.cancel(),
                Some("key") => match event["key"].as_str() {
                    Some("ArrowUp") => next -= 12.,
                    Some("ArrowDown") => next += 12.,
                    _ => {}
                },
                _ => {}
            }
        }
        if next != top as f64 {
            let available = self.available(file);
            let height = Self::bounded(next.round() as usize, available);
            self.ratio = Some(height as f64 / available as f64);
        }
        self.top(file) != top
    }

    pub fn respond(&mut self, msg: &Value, tab: usize) -> Result<bool> {
        let p = &msg["params"];
        let resized = matches!(tab, 1 | 2)
            && self.input(tab == 2, p["events"].as_array().map_or(&[], Vec::as_slice));
        let active = self.grab.is_some() || self.hover_until.is_some();
        let result = if p["initial"] == true || self.painted_active != active {
            self.painted_active = active;
            divider(p, active)
        } else {
            json!({"unchanged":true})
        };
        frame(json!({"jsonrpc":"2.0","id":msg["id"],"result":result}).to_string())?;
        Ok(resized)
    }
}

fn divider(p: &Value, active: bool) -> Value {
    // Winc stretches one column across the canvas. The thin line and its
    // larger hit area stay the same size when switching colors.
    let height = p["height"].as_u64().unwrap_or(1).clamp(1, CANVAS as u64) as usize;
    let color = if active {
        [121, 175, 241, 255]
    } else {
        [128, 136, 148, 82]
    };
    let mut pixels = vec![0; height * 4];
    for y in 0..height {
        if (y * CANVAS / height) % HANDLE == HANDLE / 2 {
            pixels[y * 4..y * 4 + 4].copy_from_slice(&color);
        }
    }
    json!({"width":1,"height":height,"data":STANDARD.encode(pixels)})
}
