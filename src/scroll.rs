//! Shows that a page continues past the window. The page fades out at that edge, and a slim
//! thumb appears beside it while it scrolls or the pointer is near.
use crate::{Page, Section};
use gpui::{
    AbsoluteLength, App, Bounds, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rems,
    ScrollHandle, Styled as _, Window, canvas, fill, linear_color_stop, linear_gradient, point, px,
    rgb, size,
};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const SHADE: u32 = 0x0008_0f20;
const THUMB: u32 = 0x00c7_d0e3;
/// How long the thumb stays after the page stops moving.
const LINGER: Duration = Duration::from_millis(650);
/// Seconds the thumb takes to appear or disappear.
const EASE: f32 = 0.16;
/// Steps in which the fades weaken towards the splash art.
const FEATHER: u8 = 32;

#[derive(Default)]
struct State {
    /// Where the page was when it was last drawn, and when that last changed.
    offset: Pixels,
    moved: Option<Instant>,
    /// How far below the top of the thumb the pointer holds it.
    grab: Option<Pixels>,
    hovered: bool,
    /// From 0 to 1: how visible the thumb is, and how much it is widened.
    shown: f32,
    wide: f32,
    drawn: Option<Instant>,
}

/// The scroll position of the open page.
#[derive(Clone, Default)]
pub struct Scroll {
    page: Option<(Page, Section)>,
    pub handle: ScrollHandle,
    state: Rc<RefCell<State>>,
}

/// Where everything goes in one frame. Pages without overflow have none.
struct Lane {
    hitbox: Hitbox,
    track: Bounds<Pixels>,
    view: Bounds<Pixels>,
    /// The right edge of the page's content.
    edge: Pixels,
    thumb: Pixels,
    max: Pixels,
}

impl Lane {
    fn travel(&self) -> Pixels {
        (self.track.size.height - self.thumb).max(px(1.))
    }

    /// The top of the thumb when the page is scrolled by `offset`.
    fn start(&self, offset: Pixels) -> Pixels {
        self.travel() * (offset / self.max)
    }
}

impl Scroll {
    /// Start at the top whenever another page or group opens. Home is `None`.
    pub fn open(&mut self, page: Option<(Page, Section)>) {
        if self.page != page {
            *self = Self {
                page,
                ..Self::default()
            };
        }
    }

    /// Draw over a page whose content starts at `left`. The thumb begins `top` below the
    /// window's edge. This must come after the page, to see where it is in the same frame.
    pub fn overlay(&self, left: AbsoluteLength, width: Rems, top: Rems) -> impl IntoElement {
        let (measured, painted) = (self.clone(), self.clone());
        canvas(
            move |_, window, _| {
                let rem = window.rem_size();
                let edge = left.to_pixels(rem) + width.to_pixels(rem);
                let lane = measured.lane(edge, top, window);
                if lane.is_none() {
                    *measured.state.borrow_mut() = State::default();
                }
                lane
            },
            move |_, lane, window, cx| {
                if let Some(lane) = lane {
                    painted.paint(lane, window, cx);
                }
            },
        )
        .absolute()
        .size_full()
    }

    fn offset(&self) -> Pixels {
        -self.handle.offset().y
    }

    fn scroll_to(&self, offset: Pixels, max: Pixels) {
        let x = self.handle.offset().x;
        self.handle.set_offset(point(x, -offset.clamp(px(0.), max)));
    }

    fn lane(&self, edge: Pixels, top: Rems, window: &mut Window) -> Option<Lane> {
        let rem = window.rem_size();
        let max = self.handle.max_offset().y;
        let view = self.handle.bounds();
        // The page starts after the window's margin.
        let edge = view.left() + edge;
        let track = Bounds::from_corners(
            point(edge + rem * 0.13, view.top() + top.to_pixels(rem)),
            point(edge + rem * 1.44, view.bottom() - rem * 2.1),
        );
        let shortest = rem * 2.;
        if max < px(1.) || track.size.height < shortest * 2. {
            return None;
        }
        let share = view.size.height / (view.size.height + max);
        Some(Lane {
            // The wheel must still reach the page here.
            hitbox: window.insert_hitbox(track, HitboxBehavior::BlockMouseExceptScroll),
            track,
            view,
            edge,
            thumb: (track.size.height * share).max(shortest),
            max,
        })
    }

    fn paint(&self, lane: Lane, window: &mut Window, cx: &mut App) {
        let rem = window.rem_size();
        let offset = self.offset();
        let depth = |distance: Pixels| (distance / (rem * 1.3)).clamp(0., 1.) * 0.8;
        paint_fades(&lane, depth(offset), depth(lane.max - offset), window);

        let now = Instant::now();
        let (shown, wide, dragging) = {
            let mut state = self.state.borrow_mut();
            if (offset - state.offset).abs() > px(0.1) {
                state.offset = offset;
                state.moved = Some(now);
            }
            let dragging = state.grab.is_some();
            state.hovered = lane.hitbox.is_hovered(window);
            let near = dragging || state.hovered;
            let moving = state.moved.is_some_and(|t| now - t < LINGER);
            // Nothing is drawn while the thumb is at rest, so the first step must be small.
            let elapsed = state
                .drawn
                .replace(now)
                .map_or(0., |t| (now - t).as_secs_f32().min(1. / 30.));
            let step = if cx.reduce_motion() {
                1.
            } else {
                elapsed / EASE
            };
            let targets = (f32::from(near || moving), f32::from(near));
            state.shown = approach(state.shown, targets.0, step);
            state.wide = approach(state.wide, targets.1, step);
            let settled = (state.shown - targets.0).abs() + (state.wide - targets.1).abs() == 0.;
            if moving || !settled {
                window.request_animation_frame();
            }
            (state.shown, state.wide, dragging)
        };

        if shown > 0. {
            let width = rem * (0.2 + 0.13 * wide);
            let alpha = if dragging { 0.9 } else { 0.57 + 0.16 * wide };
            let bounds = Bounds::new(
                point(
                    lane.edge + rem * 0.82 - width / 2.,
                    lane.track.top() + lane.start(offset),
                ),
                size(width, lane.thumb),
            );
            let color = Hsla::from(rgb(THUMB)).opacity(alpha * shown);
            window.paint_quad(fill(bounds, color).corner_radii(width / 2.));
        }
        if dragging {
            window.set_window_cursor_style(CursorStyle::ClosedHand);
        } else {
            window.set_cursor_style(CursorStyle::OpenHand, &lane.hitbox);
        }
        self.listen(lane, window);
    }

    /// Drag the thumb, or click beside it to move by one screen.
    fn listen(&self, lane: Lane, window: &mut Window) {
        let view = window.current_view();
        let lane = Rc::new(lane);

        let (this, area) = (self.clone(), lane.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !area.hitbox.is_hovered(window)
            {
                return;
            }
            let y = event.position.y - area.track.top();
            let start = area.start(this.offset());
            if y < start {
                this.scroll_to(this.offset() - area.view.size.height, area.max);
            } else if y > start + area.thumb {
                this.scroll_to(this.offset() + area.view.size.height, area.max);
            }
            this.state.borrow_mut().grab = Some(y - area.start(this.offset()));
            cx.stop_propagation();
            cx.notify(view);
        });

        let this = self.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let mut state = this.state.borrow_mut();
            if event.pressed_button != Some(MouseButton::Left) {
                // It may have been released where this window could not see it.
                state.grab = None;
            }
            if let Some(grab) = state.grab {
                let y = event.position.y - lane.track.top() - grab;
                this.scroll_to(lane.max * (y / lane.travel()), lane.max);
                cx.stop_propagation();
                cx.notify(view);
            } else if state.hovered != lane.hitbox.is_hovered(window) {
                cx.notify(view);
            }
        });

        let this = self.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && this.state.borrow_mut().grab.take().is_some() {
                cx.notify(view);
            }
        });
    }
}

fn approach(value: f32, target: f32, step: f32) -> f32 {
    value + (target - value).clamp(-step, step)
}

/// Dissolve the page into the background at the edges it continues past. Each gradient only
/// runs vertically, so narrow ones side by side soften the end that faces the splash art.
fn paint_fades(lane: &Lane, top: f32, bottom: f32, window: &mut Window) {
    let rem = window.rem_size();
    let height = rem * 2.1;
    let solid = lane.edge - rem * 1.2;
    let strip = rem * 4.2 / f32::from(FEATHER);
    let mut left = lane.view.left();
    for step in 0..FEATHER {
        let right = window.pixel_snap(solid + strip * f32::from(step));
        let strength = 1. - f32::from(step) / f32::from(FEATHER);
        for (alpha, y, angle) in [
            (top, lane.view.top(), 180.),
            (bottom, lane.view.bottom() - height, 0.),
        ] {
            if alpha > 0. {
                let shade = Hsla::from(rgb(SHADE));
                window.paint_quad(fill(
                    Bounds::from_corners(point(left, y), point(right, y + height)),
                    linear_gradient(
                        angle,
                        linear_color_stop(shade.opacity(alpha * strength), 0.),
                        linear_color_stop(shade.opacity(0.), 1.),
                    ),
                ));
            }
        }
        left = right;
    }
}
