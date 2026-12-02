//! Interactive `rust://newtab` n8n Workflow Node Canvas rendered natively in GPUI
//! with hardware-accelerated dot grid, cubic Bezier wires, and draggable launch nodes.

use crate::app::RustBrowserApp;
use crate::storage::CanvasNodeData;
use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::{self, ThemePalette, hsla_alpha, info_cyan, status_green};
use gpui::{
    AnyElement, Bounds, Context, Corners, Entity, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, SharedString, canvas, div, fill, point,
    prelude::*, px, size,
};

#[derive(Debug, Clone)]
pub enum CanvasAction {
    Navigate(String),
    OpenPanel(String),
    AddNode {
        title: String,
        url: String,
        category: String,
        color_hex: String,
    },
    DeleteNode(String),
}

pub struct WorkflowCanvasState {
    pub pan: (f32, f32),
    pub dragging_bg: bool,
    pub dragging_node_idx: Option<usize>,
    pub drag_last_pos: Option<(f32, f32)>,
    pub show_add_node_modal: bool,
    pub search_input: Entity<TextInput>,
    pub new_title: Entity<TextInput>,
    pub new_url: Entity<TextInput>,
    pub new_category: Entity<TextInput>,
    pub new_color: Entity<TextInput>,
}

impl WorkflowCanvasState {
    pub fn new(cx: &mut Context<RustBrowserApp>) -> Self {
        let search_input =
            cx.new(|cx| TextInput::new(cx, "Type URL or search query...", false));
        let new_title = cx.new(|cx| TextInput::new(cx, "Node title...", false));
        let new_url = cx.new(|cx| TextInput::new(cx, "https://...", false));
        let new_category = cx.new(|cx| {
            let mut input = TextInput::new(cx, "Category", false);
            input.set_text("Web App", cx);
            input
        });
        let new_color = cx.new(|cx| {
            let mut input = TextInput::new(cx, "#EA4B71", false);
            input.set_text("#EA4B71", cx);
            input
        });

        cx.subscribe(&search_input, |this, input, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submit(text) = event {
                let target = text.trim().to_string();
                if !target.is_empty() {
                    input.update(cx, |ti, cx| ti.clear(cx));
                    this.handle_canvas_action(CanvasAction::Navigate(target), cx);
                }
            }
        })
        .detach();

        Self {
            pan: (0.0, 0.0),
            dragging_bg: false,
            dragging_node_idx: None,
            drag_last_pos: None,
            show_add_node_modal: false,
            search_input,
            new_title,
            new_url,
            new_category,
            new_color,
        }
    }

    pub fn sync_input_colors(&self, palette: &ThemePalette, cx: &mut Context<RustBrowserApp>) {
        let sel = hsla_alpha(palette.brand_pink, 0.34);
        for (entity, sz) in [
            (&self.search_input, px(12.5)),
            (&self.new_title, px(12.5)),
            (&self.new_url, px(12.5)),
            (&self.new_category, px(12.0)),
            (&self.new_color, px(12.0)),
        ] {
            entity.update(cx, |input, _| {
                input.set_colors(
                    palette.text_primary,
                    palette.text_muted,
                    sel,
                    palette.brand_pink,
                    sz,
                );
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_workflow_canvas(
    palette: &ThemePalette,
    state: &WorkflowCanvasState,
    nodes: &[CanvasNodeData],
    blocked_total: u64,
    active_tab_count: usize,
    sleeping_tab_count: usize,
    discarded_tab_count: usize,
    extension_count: usize,
    cx: &mut Context<RustBrowserApp>,
) -> AnyElement {
    let palette_copy = *palette;
    let pan = state.pan;
    let wire_nodes: Vec<(f32, f32, gpui::Hsla)> = nodes
        .iter()
        .map(|n| {
            (
                n.x,
                n.y,
                theme::parse_hex_color(&n.color_hex, palette.brand_pink),
            )
        })
        .collect();

    let origin_x = 36.0 + pan.0;
    let origin_y = 66.0 + pan.1;

    // 1. Hardware-rendered dot grid + Bezier wires + node connector ports
    let bg_canvas = canvas(
        move |_bounds, _window, _cx| {},
        move |bounds: Bounds<Pixels>, _, window, _cx| {
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                // Base surface
                window.paint_quad(fill(bounds, palette_copy.canvas_bg));

                // Subtle n8n dot grid
                let spacing = 24.0_f32;
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let bw = f32::from(bounds.size.width);
                let bh = f32::from(bounds.size.height);

                let start_x = ox + pan.0.rem_euclid(spacing);
                let start_y = oy + pan.1.rem_euclid(spacing);
                let dot_color = hsla_alpha(
                    palette_copy.grid_dot,
                    if palette_copy.is_dark { 0.85 } else { 0.72 },
                );
                let mut y = start_y;
                while y < oy + bh {
                    let mut x = start_x;
                    while x < ox + bw {
                        window.paint_quad(fill(
                            Bounds::new(point(px(x), px(y)), size(px(2.0), px(2.0))),
                            dot_color,
                        ));
                        x += spacing;
                    }
                    y += spacing;
                }

                // Anchor coordinates relative to canvas bounds
                let base_x = ox + 36.0 + pan.0;
                let base_y = oy + 66.0 + pan.1;

                let trigger_out = point(px(base_x + 286.0), px(base_y + 120.0 + 78.0));
                let shields_in = point(px(base_x + 356.0), px(base_y + 24.0 + 82.0));
                let shields_out = point(px(base_x + 356.0 + 276.0), px(base_y + 24.0 + 82.0));
                let engine_in = point(px(base_x + 356.0), px(base_y + 220.0 + 78.0));
                let engine_out = point(px(base_x + 356.0 + 276.0), px(base_y + 220.0 + 78.0));

                let mut paint_wire = |from: gpui::Point<Pixels>,
                                      to: gpui::Point<Pixels>,
                                      color: gpui::Hsla| {
                    let dx = (f32::from(to.x) - f32::from(from.x)).abs().max(48.0) * 0.48;
                    let c1 = point(px(f32::from(from.x) + dx), from.y);
                    let c2 = point(px(f32::from(to.x) - dx), to.y);

                    let mut glow = PathBuilder::stroke(px(5.0));
                    glow.move_to(from);
                    glow.cubic_bezier_to(to, c1, c2);
                    if let Ok(path) = glow.build() {
                        window.paint_path(path, hsla_alpha(color, 0.16));
                    }

                    let mut stroke = PathBuilder::stroke(px(2.0));
                    stroke.move_to(from);
                    stroke.cubic_bezier_to(to, c1, c2);
                    if let Ok(path) = stroke.build() {
                        window.paint_path(path, hsla_alpha(color, 0.85));
                    }

                    // Connector port dots
                    for pt in [from, to] {
                        let dot_bounds = Bounds::new(
                            point(pt.x - px(4.5), pt.y - px(4.5)),
                            size(px(9.0), px(9.0)),
                        );
                        window.paint_quad(gpui::PaintQuad {
                            bounds: dot_bounds,
                            corner_radii: Corners::all(px(5.0)),
                            background: color.into(),
                            border_widths: gpui::Edges::all(px(1.5)),
                            border_color: palette_copy.canvas_bg,
                            border_style: gpui::BorderStyle::Solid,
                        });
                    }
                };

                paint_wire(trigger_out, shields_in, palette_copy.brand_pink);
                paint_wire(trigger_out, engine_in, palette_copy.coral_primary);

                for (idx, (nx, ny, col)) in wire_nodes.iter().enumerate() {
                    let node_in = point(px(base_x + *nx), px(base_y + *ny + 46.0));
                    let wire_from = if idx % 2 == 0 { shields_out } else { engine_out };
                    paint_wire(wire_from, node_in, *col);
                }
            });
        },
    )
    .size_full()
    .absolute()
    .inset_0();

    // 2. Top Canvas Overlay Toolbar
    let top_bar = div()
        .absolute()
        .top(px(14.0))
        .left(px(18.0))
        .right(px(18.0))
        .h(px(36.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(999.0))
                        .bg(hsla_alpha(palette.brand_pink, 0.16))
                        .border_1()
                        .border_color(hsla_alpha(palette.brand_pink, 0.45))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.coral_primary)
                        .child("RUSTBROWSER CANVAS"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_muted)
                        .child("Drag background to pan • Drag destination nodes to organize your workspace"),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("canvas_reset_view")
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(palette.card_bg)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.hover_bg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.canvas_state.pan = (0.0, 0.0);
                            cx.notify();
                        }))
                        .child("Reset View"),
                )
                .child(
                    div()
                        .id("canvas_add_node_btn")
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(palette.brand_pink)
                        .border_1()
                        .border_color(palette.coral_primary)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::white())
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.canvas_state.show_add_node_modal =
                                !this.canvas_state.show_add_node_modal;
                            cx.notify();
                        }))
                        .child("+ Add Node"),
                ),
        );

    // 3. Core Workflow Node 1: Omnibox Trigger
    let search_entity = state.search_input.clone();
    let trigger_node = node_card_shell(
        palette,
        origin_x,
        origin_y + 120.0,
        286.0,
        "OMNIBOX TRIGGER",
        "Search or Navigate",
        palette.brand_pink,
        "Ready",
        status_green(),
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(palette.input_bg)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(search_entity.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("canvas_trigger_exec")
                            .px(px(11.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.brand_pink)
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::white())
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.92))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let target = search_entity.read(cx).text().trim().to_string();
                                if !target.is_empty() {
                                    search_entity.update(cx, |ti, cx| ti.clear(cx));
                                    this.handle_canvas_action(CanvasAction::Navigate(target), cx);
                                }
                            }))
                            .child("Execute ▸"),
                    )
                    .child(
                        div()
                            .id("canvas_cmd_palette")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.hover_bg)
                            .border_1()
                            .border_color(palette.border_subtle)
                            .text_size(px(12.0))
                            .text_color(palette.text_secondary)
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.active_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.handle_canvas_action(
                                    CanvasAction::OpenPanel("palette".to_string()),
                                    cx,
                                );
                            }))
                            .child("Cmd Palette"),
                    ),
            )
            .into_any_element(),
    );

    // 4. Core Workflow Node 2: adblock-rust Shields Gate
    let est_mb_saved = (blocked_total as f64) * 0.14;
    let shields_node = node_card_shell(
        palette,
        origin_x + 356.0,
        origin_y + 24.0,
        276.0,
        "RUST ADBLOCK ENGINE",
        "adblock-rust Shields",
        palette.coral_primary,
        "Active",
        status_green(),
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(22.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.coral_primary)
                            .child(format!("{blocked_total}")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(palette.text_primary)
                                    .child("Requests blocked"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(format!("~{est_mb_saved:.1} MB bandwidth & RAM saved")),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(canvas_secondary_btn(
                        "canvas_inspect_filters",
                        "Inspect Filters",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.handle_canvas_action(
                                CanvasAction::OpenPanel("shields".to_string()),
                                cx,
                            );
                        }),
                    ))
                    .child(canvas_secondary_btn(
                        "canvas_open_exts",
                        "Extensions",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.handle_canvas_action(
                                CanvasAction::OpenPanel("extensions".to_string()),
                                cx,
                            );
                        }),
                    )),
            )
            .into_any_element(),
    );

    // 5. Core Workflow Node 3: Engine & Memory Saver Telemetry
    let engine_node = node_card_shell(
        palette,
        origin_x + 356.0,
        origin_y + 220.0,
        276.0,
        "GPUI + WEBVIEW2 SHELL",
        "Engine & Memory Saver",
        info_cyan(),
        "Optimal",
        status_green(),
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(palette.text_secondary)
                    .child(format!(
                        "Tabs: {active_tab_count} total • {sleeping_tab_count} sleeping • {discarded_tab_count} hibernated"
                    )),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.text_muted)
                    .child(format!("WebExtensions loaded: {extension_count} (MV3)")),
            )
            .child(
                div()
                    .pt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(canvas_secondary_btn(
                        "canvas_memory_mgr",
                        "Memory Manager",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.handle_canvas_action(
                                CanvasAction::OpenPanel("performance".to_string()),
                                cx,
                            );
                        }),
                    ))
                    .child(canvas_secondary_btn(
                        "canvas_pw_vault",
                        "Password Vault",
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.handle_canvas_action(
                                CanvasAction::OpenPanel("passwords".to_string()),
                                cx,
                            );
                        }),
                    )),
            )
            .into_any_element(),
    );

    // 6. Draggable Quick-Launch Service Nodes
    let mut service_elements: Vec<AnyElement> = Vec::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        let accent = theme::parse_hex_color(&node.color_hex, palette.brand_pink);
        let node_id_del = node.id.clone();
        let node_url = node.url.clone();
        let short_url = if node.url.chars().count() > 26 {
            let head: String = node.url.chars().take(26).collect();
            format!("{head}…")
        } else {
            node.url.clone()
        };

        let card = div()
            .id(SharedString::from(format!("service_node_{}", node.id)))
            .absolute()
            .left(px(origin_x + node.x))
            .top(px(origin_y + node.y))
            .w(px(240.0))
            .rounded(px(11.0))
            .bg(palette.card_bg)
            .border_1()
            .border_color(palette.border_subtle)
            .shadow_md()
            .overflow_hidden()
            .cursor_grab()
            .hover(|s| s.border_color(palette.coral_primary).bg(palette.hover_bg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.canvas_state.dragging_node_idx = Some(idx);
                    this.canvas_state.dragging_bg = false;
                    this.canvas_state.drag_last_pos =
                        Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                }),
            )
            .child(
                div()
                    .flex()
                    .child(div().w(px(4.0)).bg(accent).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(11.0))
                            .py(px(9.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(accent)
                                            .child(node.category.to_uppercase()),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "del_node_{}",
                                                node.id
                                            )))
                                            .w(px(18.0))
                                            .h(px(18.0))
                                            .rounded(px(5.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(12.0))
                                            .text_color(palette.text_muted)
                                            .cursor_pointer()
                                            .hover(|s| {
                                                s.bg(hsla_alpha(theme::danger_red(), 0.2))
                                                    .text_color(theme::danger_red())
                                            })
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.handle_canvas_action(
                                                    CanvasAction::DeleteNode(node_id_del.clone()),
                                                    cx,
                                                );
                                            }))
                                            .child("×"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(node.title.clone()),
                            )
                            .child(
                                div()
                                    .pt(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(10.5))
                                            .text_color(palette.text_muted)
                                            .truncate()
                                            .child(short_url),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "open_node_{}",
                                                node.id
                                            )))
                                            .px(px(8.0))
                                            .py(px(3.0))
                                            .rounded(px(6.0))
                                            .bg(palette.active_bg)
                                            .border_1()
                                            .border_color(accent)
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if palette.is_dark {
                                                gpui::white()
                                            } else {
                                                palette.text_primary
                                            })
                                            .cursor_pointer()
                                            .hover(|s| s.opacity(0.9))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.handle_canvas_action(
                                                    CanvasAction::Navigate(node_url.clone()),
                                                    cx,
                                                );
                                            }))
                                            .child("Open ▸"),
                                    ),
                            ),
                    ),
            )
            .into_any_element();
        service_elements.push(card);
    }

    let mut root = div()
        .id("workflow_canvas_root")
        .relative()
        .size_full()
        .overflow_hidden()
        .bg(palette.canvas_bg)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, _| {
                this.canvas_state.dragging_bg = true;
                this.canvas_state.dragging_node_idx = None;
                this.canvas_state.drag_last_pos =
                    Some((f32::from(ev.position.x), f32::from(ev.position.y)));
            }),
        )
        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
            let cur = (f32::from(ev.position.x), f32::from(ev.position.y));
            if let Some(prev) = this.canvas_state.drag_last_pos {
                let dx = cur.0 - prev.0;
                let dy = cur.1 - prev.1;
                if let Some(idx) = this.canvas_state.dragging_node_idx {
                    if let Some(node) = this.canvas_nodes.get_mut(idx) {
                        node.x += dx;
                        node.y += dy;
                        this.canvas_state.drag_last_pos = Some(cur);
                        cx.notify();
                    }
                } else if this.canvas_state.dragging_bg {
                    this.canvas_state.pan.0 += dx;
                    this.canvas_state.pan.1 += dy;
                    this.canvas_state.drag_last_pos = Some(cur);
                    cx.notify();
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _: &MouseUpEvent, _, _| {
                if let Some(idx) = this.canvas_state.dragging_node_idx.take() {
                    this.persist_moved_canvas_node(idx);
                }
                this.canvas_state.dragging_bg = false;
                this.canvas_state.drag_last_pos = None;
            }),
        )
        .child(bg_canvas)
        .child(trigger_node)
        .child(shields_node)
        .child(engine_node)
        .children(service_elements)
        .child(top_bar);

    // 7. Add Service Node Modal
    if state.show_add_node_modal {
        let title_in = state.new_title.clone();
        let url_in = state.new_url.clone();
        let cat_in = state.new_category.clone();
        let col_in = state.new_color.clone();

        let modal = div()
            .absolute()
            .inset_0()
            .bg(hsla_alpha(gpui::black(), 0.45))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w(px(360.0))
                    .p(px(18.0))
                    .rounded(px(14.0))
                    .bg(palette.chrome_bg)
                    .border_1()
                    .border_color(palette.brand_pink)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text_primary)
                            .child("Add Workflow Launch Node"),
                    )
                    .child(modal_field("Title", title_in.clone(), palette))
                    .child(modal_field("URL", url_in.clone(), palette))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .child(modal_field("Category", cat_in.clone(), palette)),
                            )
                            .child(
                                div()
                                    .w(px(108.0))
                                    .child(modal_field("Color", col_in.clone(), palette)),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("canvas_modal_create")
                                    .px(px(14.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(palette.brand_pink)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(gpui::white())
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.92))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let title = title_in.read(cx).text().trim().to_string();
                                        let url = url_in.read(cx).text().trim().to_string();
                                        let category = cat_in.read(cx).text().trim().to_string();
                                        let color_hex = col_in.read(cx).text().trim().to_string();
                                        if !title.is_empty() && !url.is_empty() {
                                            title_in.update(cx, |ti, cx| ti.clear(cx));
                                            url_in.update(cx, |ti, cx| ti.clear(cx));
                                            this.canvas_state.show_add_node_modal = false;
                                            this.handle_canvas_action(
                                                CanvasAction::AddNode {
                                                    title,
                                                    url,
                                                    category,
                                                    color_hex,
                                                },
                                                cx,
                                            );
                                        }
                                    }))
                                    .child("Create Node"),
                            )
                            .child(canvas_secondary_btn(
                                "canvas_modal_cancel",
                                "Cancel",
                                palette,
                                cx.listener(|this, _, _, cx| {
                                    this.canvas_state.show_add_node_modal = false;
                                    cx.notify();
                                }),
                            )),
                    ),
            );
        root = root.child(modal);
    }

    root.into_any_element()
}

fn modal_field(label: &str, input: Entity<TextInput>, palette: &ThemePalette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(label.to_string()),
        )
        .child(
            div()
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .bg(palette.input_bg)
                .border_1()
                .border_color(palette.border_subtle)
                .child(input),
        )
        .into_any_element()
}

fn canvas_secondary_btn(
    id: &'static str,
    label: &'static str,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(7.0))
        .bg(palette.hover_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .text_size(px(11.5))
        .text_color(palette.text_secondary)
        .cursor_pointer()
        .hover(|s| s.bg(palette.active_bg).text_color(palette.text_primary))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn node_card_shell(
    palette: &ThemePalette,
    left: f32,
    top: f32,
    width: f32,
    category: &str,
    title: &str,
    accent: gpui::Hsla,
    status_label: &str,
    status_color: gpui::Hsla,
    body: AnyElement,
) -> AnyElement {
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .rounded(px(12.0))
        .bg(palette.card_bg)
        .border_1()
        .border_color(palette.border_subtle)
        .shadow_md()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px(px(12.0))
                .py(px(7.0))
                .bg(palette.node_header_bg)
                .border_b_1()
                .border_color(palette.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(category.to_string()),
                )
                .child(
                    div()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(hsla_alpha(status_color, 0.16))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(status_color)
                        .child(status_label.to_string()),
                ),
        )
        .child(
            div()
                .px(px(12.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_primary)
                        .child(title.to_string()),
                )
                .child(body),
        )
        .into_any_element()
}
