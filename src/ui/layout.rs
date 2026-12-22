use taffy::prelude::*;
use taffy::{Overflow, Point};

use crate::config::{MAX_SCALE, MIN_SCALE};
use crate::core::state::{ActiveTab, NotchPhase, NotchState, StatsState};
use crate::ui::geometry::NotchOutline;
use crate::ui::theme::Theme;

const SHELF_COLUMNS: usize = 3;
const SHELF_CARD_HEIGHT: f32 = 46.0;
const SHELF_ROW_GAP: f32 = 6.0;
const SHELF_COL_GAP: f32 = 8.0;
const SHELF_REMOVE_SIZE: f32 = 18.0;
const SHELF_REMOVE_INSET: f32 = 4.0;
const MEDIA_ART_SIZE: f32 = 76.0;
const MEDIA_META_HEIGHT: f32 = 40.0;
const MEDIA_BTN_HEIGHT: f32 = 28.0;
const MEDIA_BTN_WIDTH: f32 = 32.0;
const MEDIA_PLAY_BTN_WIDTH: f32 = 40.0;

/// Axis-aligned rectangle in logical DIPs relative to the overlay window origin `(0, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RectDip {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectDip {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && x >= self.x
            && x < self.x + self.w
            && y >= self.y
            && y < self.y + self.h
    }

    pub fn overlaps(&self, other: &RectDip) -> bool {
        if self.w <= 0.0 || self.h <= 0.0 || other.w <= 0.0 || other.h <= 0.0 {
            return false;
        }
        self.x < other.x + other.w
            && self.x + self.w > other.x
            && self.y < other.y + other.h
            && self.y + self.h > other.y
    }
}

/// Interactive hit-test targets emitted by the layout engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    CompactPill,
    TabShelf,
    TabMusic,
    TabStats,
    ShelfSelect,
    ShelfClear,
    ShelfCard(usize),
    ShelfCardRemove(usize),
    MediaPrev,
    MediaPlayPause,
    MediaNext,
}

/// Semantic visual role carried on each `LayoutItem` so the renderer draws
/// directly from `LayoutSnapshot` without recomputing layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutRole {
    HeaderTab {
        tab: ActiveTab,
        active: bool,
        count: usize,
    },
    HeaderButton {
        active: bool,
        destructive_on_hover: bool,
    },
    HeaderStatus,
    ShelfDropZone {
        is_drag_hover: bool,
        empty: bool,
    },
    ShelfCard {
        index: usize,
        is_dir: bool,
        selected: bool,
        missing: bool,
    },
    ShelfCardRemove {
        index: usize,
    },
    MediaArtwork,
    MediaMeta,
    MediaControlPrev,
    MediaControlPlayPause {
        is_playing: bool,
    },
    MediaControlNext,
    StatsClockCard,
    StatsBatteryCard,
    StatsCpuCard,
    StatsRamCard,
    CompactStatusLeft,
    CompactStatusRight,
    CompactPill,
}

/// Single positioned element ready for Direct2D rendering and hit testing.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutItem {
    pub target: Option<HitTarget>,
    pub role: LayoutRole,
    pub rect: RectDip,
    pub label: String,
    pub detail: String,
}

/// Complete layout pass output for the current frame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LayoutSnapshot {
    pub compact_left: RectDip,
    pub compact_right: RectDip,
    pub body_clip: RectDip,
    pub shelf_content_height: f32,
    pub items: Vec<LayoutItem>,
}

impl LayoutSnapshot {
    pub fn header_hit_rects(&self) -> Vec<RectDip> {
        self.items
            .iter()
            .filter(|item| {
                matches!(
                    item.target,
                    Some(
                        HitTarget::TabShelf
                            | HitTarget::TabMusic
                            | HitTarget::TabStats
                            | HitTarget::ShelfSelect
                            | HitTarget::ShelfClear
                    )
                )
            })
            .map(|item| item.rect)
            .collect()
    }
}

pub fn compute_layout(state: &NotchState, outline: &NotchOutline, scale: f32) -> LayoutSnapshot {
    if state.phase() == NotchPhase::Hidden {
        return LayoutSnapshot::default();
    }

    let s = sanitize_scale(scale);
    let body_w = (outline.body_right - outline.body_left).max(0.0);
    let body_h = outline.body_height.max(0.0);
    if body_w <= 0.0 || body_h <= 0.0 {
        return LayoutSnapshot::default();
    }

    match state.phase() {
        NotchPhase::Hidden => LayoutSnapshot::default(),
        NotchPhase::Compact => compute_compact_layout(state, outline, body_w, body_h, s),
        NotchPhase::Expanded => compute_expanded_layout(state, outline, body_w, body_h, s),
    }
}

fn compute_compact_layout(
    state: &NotchState,
    outline: &NotchOutline,
    body_w: f32,
    body_h: f32,
    s: f32,
) -> LayoutSnapshot {
    let pad_x = Theme::COMPACT_PAD_X * s;
    let gap = Theme::BODY_GAP * s;
    let left_text = format_compact_left(state);
    let right_text = format_compact_right(state.stats());
    let right_w = estimate_text_width(&right_text, s, 6.6, 8.0, 36.0, 130.0);

    let mut tree: TaffyTree<()> = TaffyTree::new();
    let left_node = tree
        .new_leaf(Style {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_size: Size {
                width: length(0.0_f32),
                height: length(0.0_f32),
            },
            size: Size {
                width: auto(),
                height: percent(1.0_f32),
            },
            ..Default::default()
        })
        .expect("compact left node");

    let right_node = tree
        .new_leaf(Style {
            flex_shrink: 1.0,
            min_size: Size {
                width: length(0.0_f32),
                height: length(0.0_f32),
            },
            size: Size {
                width: length(right_w),
                height: percent(1.0_f32),
            },
            ..Default::default()
        })
        .expect("compact right node");

    let root = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                justify_content: Some(JustifyContent::SpaceBetween),
                align_items: Some(AlignItems::Center),
                padding: Rect {
                    left: length(pad_x),
                    right: length(pad_x),
                    top: length(0.0_f32),
                    bottom: length(0.0_f32),
                },
                gap: Size {
                    width: length(gap),
                    height: length(0.0_f32),
                },
                size: Size {
                    width: length(body_w),
                    height: length(body_h),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Default::default()
            },
            &[left_node, right_node],
        )
        .expect("compact root node");

    tree.compute_layout(
        root,
        Size {
            width: AvailableSpace::Definite(body_w),
            height: AvailableSpace::Definite(body_h),
        },
    )
    .expect("compact layout");

    let compact_left = node_rect(&tree, left_node, outline.body_left, 0.0);
    let compact_right = node_rect(&tree, right_node, outline.body_left, 0.0);
    let pill_rect = RectDip {
        x: outline.body_left,
        y: 0.0,
        w: body_w,
        h: body_h,
    };

    let items = vec![
        LayoutItem {
            target: Some(HitTarget::CompactPill),
            role: LayoutRole::CompactPill,
            rect: pill_rect,
            label: String::new(),
            detail: String::new(),
        },
        LayoutItem {
            target: None,
            role: LayoutRole::CompactStatusLeft,
            rect: compact_left,
            label: left_text,
            detail: if state.media().has_session && state.media().is_playing {
                "playing".to_string()
            } else {
                String::new()
            },
        },
        LayoutItem {
            target: None,
            role: LayoutRole::CompactStatusRight,
            rect: compact_right,
            label: right_text,
            detail: if state.stats().is_charging {
                "charging".to_string()
            } else {
                String::new()
            },
        },
    ];

    LayoutSnapshot {
        compact_left,
        compact_right,
        body_clip: RectDip::default(),
        shelf_content_height: 0.0,
        items,
    }
}

fn compute_expanded_layout(
    state: &NotchState,
    outline: &NotchOutline,
    body_w: f32,
    body_h: f32,
    s: f32,
) -> LayoutSnapshot {
    let pad_x = Theme::PANEL_PAD_X * s;
    let pad_top = Theme::PANEL_PAD_TOP * s;
    let pad_bottom = Theme::PANEL_PAD_BOTTOM * s;
    let header_h = Theme::HEADER_HEIGHT * s;
    let header_gap = Theme::HEADER_GAP * s;
    let header_body_gap = Theme::HEADER_BODY_GAP * s;

    let shelf_count = state.shelf().entries().len();
    let shelf_label = if shelf_count > 0 {
        format!("Shelf {shelf_count}")
    } else {
        "Shelf".to_string()
    };
    let select_label = if state.is_selecting() {
        "Done"
    } else {
        "Select"
    };
    let status_text = format_compact_right(state.stats());

    let mut tree: TaffyTree<()> = TaffyTree::new();

    let tab_shelf = new_pill_leaf(&mut tree, pill_width(&shelf_label, s), header_h);
    let tab_music = new_pill_leaf(&mut tree, pill_width("Music", s), header_h);
    let tab_stats = new_pill_leaf(&mut tree, pill_width("Stats", s), header_h);

    let left_group = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                flex_shrink: 1.0,
                min_size: Size {
                    width: length(0.0_f32),
                    height: length(0.0_f32),
                },
                gap: Size {
                    width: length(header_gap),
                    height: length(0.0_f32),
                },
                ..Default::default()
            },
            &[tab_shelf, tab_music, tab_stats],
        )
        .expect("header left group");

    let mut right_children = Vec::new();
    let mut select_node = None;
    let mut clear_node = None;
    let mut status_node = None;

    if state.active_tab() == ActiveTab::Shelf {
        let sel = new_pill_leaf(&mut tree, pill_width(select_label, s), header_h);
        right_children.push(sel);
        select_node = Some(sel);
        if shelf_count > 0 {
            let clr = new_pill_leaf(&mut tree, pill_width("Clear", s), header_h);
            right_children.push(clr);
            clear_node = Some(clr);
        }
    } else {
        let status_w = estimate_text_width(&status_text, s, 6.6, 8.0, 36.0, 140.0);
        let st = new_pill_leaf(&mut tree, status_w, header_h);
        right_children.push(st);
        status_node = Some(st);
    }

    let right_group = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                flex_shrink: 1.0,
                min_size: Size {
                    width: length(0.0_f32),
                    height: length(0.0_f32),
                },
                gap: Size {
                    width: length(header_gap),
                    height: length(0.0_f32),
                },
                ..Default::default()
            },
            &right_children,
        )
        .expect("header right group");

    let header_node = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                justify_content: Some(JustifyContent::SpaceBetween),
                align_items: Some(AlignItems::Center),
                flex_shrink: 0.0,
                gap: Size {
                    width: length(header_gap),
                    height: length(0.0_f32),
                },
                size: Size {
                    width: percent(1.0_f32),
                    height: length(header_h),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Default::default()
            },
            &[left_group, right_group],
        )
        .expect("header row");

    let body_node = tree
        .new_leaf(Style {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_size: Size {
                width: length(0.0_f32),
                height: length(0.0_f32),
            },
            size: Size {
                width: percent(1.0_f32),
                height: auto(),
            },
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Default::default()
        })
        .expect("body node");

    let root = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                padding: Rect {
                    left: length(pad_x),
                    right: length(pad_x),
                    top: length(pad_top),
                    bottom: length(pad_bottom),
                },
                gap: Size {
                    width: length(0.0_f32),
                    height: length(header_body_gap),
                },
                size: Size {
                    width: length(body_w),
                    height: length(body_h),
                },
                overflow: Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                ..Default::default()
            },
            &[header_node, body_node],
        )
        .expect("expanded root");

    tree.compute_layout(
        root,
        Size {
            width: AvailableSpace::Definite(body_w),
            height: AvailableSpace::Definite(body_h),
        },
    )
    .expect("expanded layout");

    let header_layout = tree.layout(header_node).expect("header layout");
    let header_ox = outline.body_left + header_layout.location.x;
    let header_oy = header_layout.location.y;
    let left_layout = tree.layout(left_group).expect("left group layout");
    let left_ox = header_ox + left_layout.location.x;
    let left_oy = header_oy + left_layout.location.y;
    let right_layout = tree.layout(right_group).expect("right group layout");
    let right_ox = header_ox + right_layout.location.x;
    let right_oy = header_oy + right_layout.location.y;

    let mut items = vec![
        LayoutItem {
            target: Some(HitTarget::TabShelf),
            role: LayoutRole::HeaderTab {
                tab: ActiveTab::Shelf,
                active: state.active_tab() == ActiveTab::Shelf,
                count: shelf_count,
            },
            rect: node_rect(&tree, tab_shelf, left_ox, left_oy),
            label: shelf_label,
            detail: String::new(),
        },
        LayoutItem {
            target: Some(HitTarget::TabMusic),
            role: LayoutRole::HeaderTab {
                tab: ActiveTab::Music,
                active: state.active_tab() == ActiveTab::Music,
                count: 0,
            },
            rect: node_rect(&tree, tab_music, left_ox, left_oy),
            label: "Music".to_string(),
            detail: String::new(),
        },
        LayoutItem {
            target: Some(HitTarget::TabStats),
            role: LayoutRole::HeaderTab {
                tab: ActiveTab::Stats,
                active: state.active_tab() == ActiveTab::Stats,
                count: 0,
            },
            rect: node_rect(&tree, tab_stats, left_ox, left_oy),
            label: "Stats".to_string(),
            detail: String::new(),
        },
    ];

    if let Some(sel) = select_node {
        items.push(LayoutItem {
            target: Some(HitTarget::ShelfSelect),
            role: LayoutRole::HeaderButton {
                active: state.is_selecting(),
                destructive_on_hover: false,
            },
            rect: node_rect(&tree, sel, right_ox, right_oy),
            label: select_label.to_string(),
            detail: String::new(),
        });
    }
    if let Some(clr) = clear_node {
        items.push(LayoutItem {
            target: Some(HitTarget::ShelfClear),
            role: LayoutRole::HeaderButton {
                active: false,
                destructive_on_hover: true,
            },
            rect: node_rect(&tree, clr, right_ox, right_oy),
            label: "Clear".to_string(),
            detail: String::new(),
        });
    }
    if let Some(st) = status_node {
        items.push(LayoutItem {
            target: None,
            role: LayoutRole::HeaderStatus,
            rect: node_rect(&tree, st, right_ox, right_oy),
            label: status_text,
            detail: if state.stats().is_charging {
                "charging".to_string()
            } else {
                String::new()
            },
        });
    }

    let body_clip = node_rect(&tree, body_node, outline.body_left, 0.0);
    let mut shelf_content_height = 0.0;

    if body_clip.w > 0.0 && body_clip.h > 0.0 {
        match state.active_tab() {
            ActiveTab::Shelf => {
                shelf_content_height = build_shelf_body(state, body_clip, s, &mut items);
            }
            ActiveTab::Music => {
                build_music_body(state, body_clip, s, &mut items);
            }
            ActiveTab::Stats => {
                build_stats_body(state, body_clip, s, &mut items);
            }
        }
    }

    LayoutSnapshot {
        compact_left: RectDip::default(),
        compact_right: RectDip::default(),
        body_clip,
        shelf_content_height,
        items,
    }
}

fn build_shelf_body(
    state: &NotchState,
    body_clip: RectDip,
    s: f32,
    items: &mut Vec<LayoutItem>,
) -> f32 {
    let entries = state.shelf().entries();
    if entries.is_empty() {
        items.push(LayoutItem {
            target: None,
            role: LayoutRole::ShelfDropZone {
                is_drag_hover: state.is_drag_hover(),
                empty: true,
            },
            rect: body_clip,
            label: if state.is_drag_hover() {
                "Release to add to shelf".to_string()
            } else {
                "Drop files or folders here".to_string()
            },
            detail: "Path references only — originals are never moved".to_string(),
        });
        return 0.0;
    }

    let card_h = SHELF_CARD_HEIGHT * s;
    let row_gap = SHELF_ROW_GAP * s;
    let col_gap = SHELF_COL_GAP * s;
    let remove_size = (SHELF_REMOVE_SIZE * s).min(card_h - 4.0 * s).max(10.0);
    let remove_inset = SHELF_REMOVE_INSET * s;

    let mut grid_tree: TaffyTree<()> = TaffyTree::new();
    let mut row_nodes = Vec::new();
    let mut card_nodes: Vec<(usize, NodeId, NodeId)> = Vec::with_capacity(entries.len());

    for (row_idx, chunk) in entries.chunks(SHELF_COLUMNS).enumerate() {
        let mut children = Vec::with_capacity(SHELF_COLUMNS);
        for (col_idx, _) in chunk.iter().enumerate() {
            let entry_idx = row_idx * SHELF_COLUMNS + col_idx;
            let node = grid_tree
                .new_leaf(Style {
                    flex_grow: 1.0,
                    flex_shrink: 1.0,
                    flex_basis: length(0.0_f32),
                    min_size: Size {
                        width: length(0.0_f32),
                        height: length(card_h),
                    },
                    size: Size {
                        width: auto(),
                        height: length(card_h),
                    },
                    ..Default::default()
                })
                .expect("shelf card node");
            children.push((entry_idx, node));
        }

        let mut row_child_ids: Vec<NodeId> = children.iter().map(|(_, id)| *id).collect();
        while row_child_ids.len() < SHELF_COLUMNS {
            let spacer = grid_tree
                .new_leaf(Style {
                    flex_grow: 1.0,
                    flex_shrink: 1.0,
                    flex_basis: length(0.0_f32),
                    size: Size {
                        width: auto(),
                        height: length(card_h),
                    },
                    ..Default::default()
                })
                .expect("shelf spacer node");
            row_child_ids.push(spacer);
        }

        let row_node = grid_tree
            .new_with_children(
                Style {
                    display: Display::Flex,
                    flex_direction: FlexDirection::Row,
                    flex_shrink: 0.0,
                    gap: Size {
                        width: length(col_gap),
                        height: length(0.0_f32),
                    },
                    size: Size {
                        width: percent(1.0_f32),
                        height: length(card_h),
                    },
                    ..Default::default()
                },
                &row_child_ids,
            )
            .expect("shelf row node");

        for (entry_idx, node) in children {
            card_nodes.push((entry_idx, row_node, node));
        }
        row_nodes.push(row_node);
    }

    let grid_root = grid_tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                gap: Size {
                    width: length(0.0_f32),
                    height: length(row_gap),
                },
                size: Size {
                    width: length(body_clip.w),
                    height: auto(),
                },
                ..Default::default()
            },
            &row_nodes,
        )
        .expect("shelf grid root");

    grid_tree
        .compute_layout(
            grid_root,
            Size {
                width: AvailableSpace::Definite(body_clip.w),
                height: AvailableSpace::MaxContent,
            },
        )
        .expect("shelf grid layout");

    let content_height = grid_tree
        .layout(grid_root)
        .expect("grid root layout")
        .size
        .height;
    let max_scroll = (content_height - body_clip.h).max(0.0);
    let scroll_y = if state.shelf_scroll_y.is_finite() {
        state.shelf_scroll_y.clamp(0.0, max_scroll)
    } else {
        0.0
    };

    for (entry_idx, row_node, card_node) in card_nodes {
        let row_layout = grid_tree.layout(row_node).expect("row layout");
        let card_layout = grid_tree.layout(card_node).expect("card layout");
        let card_rect = RectDip {
            x: body_clip.x + row_layout.location.x + card_layout.location.x,
            y: body_clip.y + row_layout.location.y + card_layout.location.y - scroll_y,
            w: card_layout.size.width,
            h: card_layout.size.height,
        };

        if card_rect.y + card_rect.h <= body_clip.y || card_rect.y >= body_clip.y + body_clip.h {
            continue;
        }

        let entry = &entries[entry_idx];
        let detail = if entry.missing {
            "Missing".to_string()
        } else {
            format_file_size(entry.size_bytes, entry.is_dir)
        };

        items.push(LayoutItem {
            target: Some(HitTarget::ShelfCard(entry_idx)),
            role: LayoutRole::ShelfCard {
                index: entry_idx,
                is_dir: entry.is_dir,
                selected: entry.selected,
                missing: entry.missing,
            },
            rect: card_rect,
            label: entry.display_name.clone(),
            detail,
        });

        let remove_rect = RectDip {
            x: (card_rect.x + card_rect.w - remove_size - remove_inset).max(card_rect.x),
            y: card_rect.y + remove_inset,
            w: remove_size.min(card_rect.w),
            h: remove_size.min(card_rect.h),
        };
        if remove_rect.y + remove_rect.h > body_clip.y && remove_rect.y < body_clip.y + body_clip.h
        {
            items.push(LayoutItem {
                target: Some(HitTarget::ShelfCardRemove(entry_idx)),
                role: LayoutRole::ShelfCardRemove { index: entry_idx },
                rect: remove_rect,
                label: "Remove".to_string(),
                detail: String::new(),
            });
        }
    }

    if state.is_drag_hover() {
        items.push(LayoutItem {
            target: None,
            role: LayoutRole::ShelfDropZone {
                is_drag_hover: true,
                empty: false,
            },
            rect: body_clip,
            label: "Release to add to shelf".to_string(),
            detail: String::new(),
        });
    }

    content_height
}

fn build_music_body(state: &NotchState, body_clip: RectDip, s: f32, items: &mut Vec<LayoutItem>) {
    let media = state.media();
    let art_size = (MEDIA_ART_SIZE * s).min(body_clip.h);
    let gap = 12.0 * s;
    let btn_h = (MEDIA_BTN_HEIGHT * s).min(body_clip.h);
    let btn_w = MEDIA_BTN_WIDTH * s;
    let play_w = MEDIA_PLAY_BTN_WIDTH * s;

    let mut tree: TaffyTree<()> = TaffyTree::new();
    let art_node = tree
        .new_leaf(Style {
            flex_shrink: 0.0,
            size: Size {
                width: length(art_size),
                height: length(art_size),
            },
            ..Default::default()
        })
        .expect("media art node");

    let meta_node = tree
        .new_leaf(Style {
            flex_shrink: 0.0,
            size: Size {
                width: percent(1.0_f32),
                height: length((MEDIA_META_HEIGHT * s).min(body_clip.h)),
            },
            ..Default::default()
        })
        .expect("media meta node");

    let prev_node = new_pill_leaf(&mut tree, btn_w, btn_h);
    let play_node = new_pill_leaf(&mut tree, play_w, btn_h);
    let next_node = new_pill_leaf(&mut tree, btn_w, btn_h);

    let controls_row = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                gap: Size {
                    width: length(Theme::BODY_GAP * s),
                    height: length(0.0_f32),
                },
                ..Default::default()
            },
            &[prev_node, play_node, next_node],
        )
        .expect("media controls row");

    let right_col = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                flex_shrink: 1.0,
                justify_content: Some(JustifyContent::Center),
                min_size: Size {
                    width: length(0.0_f32),
                    height: length(0.0_f32),
                },
                gap: Size {
                    width: length(0.0_f32),
                    height: length(10.0 * s),
                },
                ..Default::default()
            },
            &[meta_node, controls_row],
        )
        .expect("media right col");

    let root = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                align_items: Some(AlignItems::Center),
                gap: Size {
                    width: length(gap),
                    height: length(0.0_f32),
                },
                size: Size {
                    width: length(body_clip.w),
                    height: length(body_clip.h),
                },
                ..Default::default()
            },
            &[art_node, right_col],
        )
        .expect("music root");

    tree.compute_layout(
        root,
        Size {
            width: AvailableSpace::Definite(body_w_or_zero(body_clip)),
            height: AvailableSpace::Definite(body_clip.h),
        },
    )
    .expect("music layout");

    let right_layout = tree.layout(right_col).expect("right col layout");
    let right_ox = body_clip.x + right_layout.location.x;
    let right_oy = body_clip.y + right_layout.location.y;
    let ctrl_layout = tree.layout(controls_row).expect("controls layout");
    let ctrl_ox = right_ox + ctrl_layout.location.x;
    let ctrl_oy = right_oy + ctrl_layout.location.y;

    let title = if media.has_session && !media.title.is_empty() {
        media.title.clone()
    } else {
        "Nothing playing".to_string()
    };
    let detail = if media.has_session {
        match (media.artist.is_empty(), media.source_app.is_empty()) {
            (false, false) => format!("{} · {}", media.artist, media.source_app),
            (false, true) => media.artist.clone(),
            (true, false) => media.source_app.clone(),
            (true, true) => String::new(),
        }
    } else {
        "Start playback in any media app".to_string()
    };

    items.push(LayoutItem {
        target: None,
        role: LayoutRole::MediaArtwork,
        rect: node_rect(&tree, art_node, body_clip.x, body_clip.y),
        label: media.thumbnail_key.clone().unwrap_or_default(),
        detail: String::new(),
    });
    items.push(LayoutItem {
        target: None,
        role: LayoutRole::MediaMeta,
        rect: node_rect(&tree, meta_node, right_ox, right_oy),
        label: title,
        detail,
    });
    items.push(LayoutItem {
        target: Some(HitTarget::MediaPrev),
        role: LayoutRole::MediaControlPrev,
        rect: node_rect(&tree, prev_node, ctrl_ox, ctrl_oy),
        label: "Previous".to_string(),
        detail: String::new(),
    });
    items.push(LayoutItem {
        target: Some(HitTarget::MediaPlayPause),
        role: LayoutRole::MediaControlPlayPause {
            is_playing: media.is_playing,
        },
        rect: node_rect(&tree, play_node, ctrl_ox, ctrl_oy),
        label: if media.is_playing { "Pause" } else { "Play" }.to_string(),
        detail: String::new(),
    });
    items.push(LayoutItem {
        target: Some(HitTarget::MediaNext),
        role: LayoutRole::MediaControlNext,
        rect: node_rect(&tree, next_node, ctrl_ox, ctrl_oy),
        label: "Next".to_string(),
        detail: String::new(),
    });
}

fn build_stats_body(state: &NotchState, body_clip: RectDip, s: f32, items: &mut Vec<LayoutItem>) {
    let stats = state.stats();
    let gap = Theme::BODY_GAP * s;

    let mut tree: TaffyTree<()> = TaffyTree::new();
    let make_card = |t: &mut TaffyTree<()>| {
        t.new_leaf(Style {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            flex_basis: length(0.0_f32),
            min_size: Size {
                width: length(0.0_f32),
                height: length(0.0_f32),
            },
            size: Size {
                width: auto(),
                height: percent(1.0_f32),
            },
            ..Default::default()
        })
        .expect("stats card")
    };

    let clock_node = make_card(&mut tree);
    let battery_node = make_card(&mut tree);
    let cpu_node = make_card(&mut tree);
    let ram_node = make_card(&mut tree);

    let top_row = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_grow: 1.0,
                flex_basis: length(0.0_f32),
                gap: Size {
                    width: length(gap),
                    height: length(0.0_f32),
                },
                size: Size {
                    width: percent(1.0_f32),
                    height: auto(),
                },
                ..Default::default()
            },
            &[clock_node, battery_node],
        )
        .expect("stats top row");

    let bottom_row = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                flex_grow: 1.0,
                flex_basis: length(0.0_f32),
                gap: Size {
                    width: length(gap),
                    height: length(0.0_f32),
                },
                size: Size {
                    width: percent(1.0_f32),
                    height: auto(),
                },
                ..Default::default()
            },
            &[cpu_node, ram_node],
        )
        .expect("stats bottom row");

    let root = tree
        .new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                gap: Size {
                    width: length(0.0_f32),
                    height: length(gap),
                },
                size: Size {
                    width: length(body_clip.w),
                    height: length(body_clip.h),
                },
                ..Default::default()
            },
            &[top_row, bottom_row],
        )
        .expect("stats root");

    tree.compute_layout(
        root,
        Size {
            width: AvailableSpace::Definite(body_clip.w),
            height: AvailableSpace::Definite(body_clip.h),
        },
    )
    .expect("stats layout");

    let top_layout = tree.layout(top_row).expect("stats top layout");
    let top_ox = body_clip.x + top_layout.location.x;
    let top_oy = body_clip.y + top_layout.location.y;
    let bot_layout = tree.layout(bottom_row).expect("stats bottom layout");
    let bot_ox = body_clip.x + bot_layout.location.x;
    let bot_oy = body_clip.y + bot_layout.location.y;

    let clock_label = if stats.clock_text.is_empty() {
        "--:--".to_string()
    } else {
        stats.clock_text.clone()
    };
    let (battery_label, battery_detail) = match stats.battery_percent {
        Some(pct) => (
            format!("{pct}%"),
            if stats.is_charging {
                "Charging".to_string()
            } else {
                "On battery".to_string()
            },
        ),
        None => (
            "AC".to_string(),
            if stats.is_charging {
                "Plugged in".to_string()
            } else {
                "No battery".to_string()
            },
        ),
    };
    let cpu_pct = sanitize_percent(stats.cpu_percent);
    let ram_pct = sanitize_percent(stats.ram_percent);
    let ram_detail = if stats.ram_total_gb > 0.0 && stats.ram_total_gb.is_finite() {
        format!(
            "{:.0}% · {:.1}/{:.1} GB",
            ram_pct,
            stats.ram_used_gb.max(0.0),
            stats.ram_total_gb
        )
    } else {
        format!("{:.0}%", ram_pct)
    };

    items.push(LayoutItem {
        target: None,
        role: LayoutRole::StatsClockCard,
        rect: node_rect(&tree, clock_node, top_ox, top_oy),
        label: clock_label,
        detail: stats.date_text.clone(),
    });
    items.push(LayoutItem {
        target: None,
        role: LayoutRole::StatsBatteryCard,
        rect: node_rect(&tree, battery_node, top_ox, top_oy),
        label: battery_label,
        detail: battery_detail,
    });
    items.push(LayoutItem {
        target: None,
        role: LayoutRole::StatsCpuCard,
        rect: node_rect(&tree, cpu_node, bot_ox, bot_oy),
        label: "CPU".to_string(),
        detail: format!("{:.0}%", cpu_pct),
    });
    items.push(LayoutItem {
        target: None,
        role: LayoutRole::StatsRamCard,
        rect: node_rect(&tree, ram_node, bot_ox, bot_oy),
        label: "RAM".to_string(),
        detail: ram_detail,
    });
}

/// Resolves pointer coordinates in DIPs to the highest-priority `HitTarget`.
/// Remove buttons (`ShelfCardRemove`) take precedence over their parent card,
/// and shelf cards/buttons are clipped strictly against `snapshot.body_clip`.
pub fn hit_test(snapshot: &LayoutSnapshot, x_dip: f32, y_dip: f32) -> Option<HitTarget> {
    if !x_dip.is_finite() || !y_dip.is_finite() {
        return None;
    }

    let in_body = snapshot.body_clip.contains(x_dip, y_dip);

    if in_body {
        for item in &snapshot.items {
            if let Some(target @ HitTarget::ShelfCardRemove(_)) = item.target {
                if item.rect.contains(x_dip, y_dip) {
                    return Some(target);
                }
            }
        }
    }

    for item in &snapshot.items {
        if let Some(target) = item.target {
            if !matches!(
                target,
                HitTarget::ShelfCard(_) | HitTarget::ShelfCardRemove(_) | HitTarget::CompactPill
            ) && item.rect.contains(x_dip, y_dip)
            {
                return Some(target);
            }
        }
    }

    if in_body {
        for item in &snapshot.items {
            if let Some(target @ HitTarget::ShelfCard(_)) = item.target {
                if item.rect.contains(x_dip, y_dip) {
                    return Some(target);
                }
            }
        }
    }

    for item in &snapshot.items {
        if let Some(target @ HitTarget::CompactPill) = item.target {
            if item.rect.contains(x_dip, y_dip) {
                return Some(target);
            }
        }
    }

    None
}

/// Formats a shelf entry size into a compact human-readable label.
pub fn format_file_size(bytes: Option<u64>, is_dir: bool) -> String {
    if is_dir {
        return "Folder".to_string();
    }
    let Some(bytes) = bytes else {
        return "—".to_string();
    };
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if (bytes as f64) < TB {
        format!("{:.1} GB", bytes as f64 / GB)
    } else {
        format!("{:.1} TB", bytes as f64 / TB)
    }
}

fn new_pill_leaf(tree: &mut TaffyTree<()>, width: f32, height: f32) -> NodeId {
    tree.new_leaf(Style {
        flex_shrink: 1.0,
        min_size: Size {
            width: length(0.0_f32),
            height: length(height),
        },
        size: Size {
            width: length(width),
            height: length(height),
        },
        ..Default::default()
    })
    .expect("pill leaf")
}

fn node_rect(tree: &TaffyTree<()>, node: NodeId, origin_x: f32, origin_y: f32) -> RectDip {
    let layout = tree.layout(node).expect("valid taffy node");
    RectDip {
        x: origin_x + layout.location.x,
        y: origin_y + layout.location.y,
        w: layout.size.width,
        h: layout.size.height,
    }
}

fn pill_width(label: &str, scale: f32) -> f32 {
    estimate_text_width(label, scale, 6.5, 22.0, 52.0, 110.0)
}

fn estimate_text_width(
    text: &str,
    scale: f32,
    per_char: f32,
    pad: f32,
    min_w: f32,
    max_w: f32,
) -> f32 {
    let base = (text.chars().count() as f32 * per_char + pad).clamp(min_w, max_w);
    base * scale
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(MIN_SCALE, MAX_SCALE)
    } else {
        1.0
    }
}

fn sanitize_percent(val: f32) -> f32 {
    if val.is_finite() {
        val.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

fn body_w_or_zero(rect: RectDip) -> f32 {
    rect.w.max(0.0)
}

fn format_compact_left(state: &NotchState) -> String {
    if state.media().has_session && !state.media().title.is_empty() {
        state.media().title.clone()
    } else {
        let count = state.shelf().entries().len();
        if count == 1 {
            "1 item".to_string()
        } else if count > 1 {
            format!("{count} items")
        } else {
            String::new()
        }
    }
}

fn format_compact_right(stats: &StatsState) -> String {
    match (stats.clock_text.is_empty(), stats.battery_percent) {
        (false, Some(pct)) => format!("{}  {pct}%", stats.clock_text),
        (false, None) => stats.clock_text.clone(),
        (true, Some(pct)) => format!("{pct}%"),
        (true, None) => "--:--".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::core::events::AppEvent;
    use crate::core::state::{ActiveTab, MediaState, StatsState};
    use crate::shelf_store::ShelfStore;
    use crate::ui::theme::Theme;

    #[test]
    fn expanded_shelf_header_never_overlaps_across_dpi_and_scales() {
        for scale in [0.85_f32, 1.0, 1.25, 1.5] {
            let state = NotchState::fixture_expanded_shelf_with_25_long_unicode_items();
            let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W * scale, 1.0, scale);
            let snap = compute_layout(&state, &outline, scale);
            let header: Vec<RectDip> = snap.header_hit_rects();
            assert_eq!(header.len(), 5); // Shelf, Music, Stats, Select, Clear
            for (i, r) in header.iter().enumerate() {
                assert!(r.w > 0.0 && r.h > 0.0);
                assert!(r.x >= outline.body_left && r.x + r.w <= outline.body_right);
                for other in &header[i + 1..] {
                    assert!(
                        !r.overlaps(other),
                        "header overlap at scale {scale}: {r:?} vs {other:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn shelf_cards_stay_within_panel_clip_and_format_folders_and_zero_bytes() {
        assert_eq!(format_file_size(None, true), "Folder");
        assert_eq!(format_file_size(Some(0), false), "0 B");
        assert_eq!(format_file_size(Some(1_887_436), false), "1.8 MB");
        assert_eq!(format_file_size(Some(512), false), "512 B");
        assert_eq!(format_file_size(Some(2_048), false), "2.0 KB");
        assert_eq!(
            format_file_size(Some(2 * 1024 * 1024 * 1024), false),
            "2.0 GB"
        );

        for scale in [0.85_f32, 1.0, 1.25, 1.5] {
            let state = NotchState::fixture_expanded_shelf_with_25_long_unicode_items();
            let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W * scale, 1.0, scale);
            let snap = compute_layout(&state, &outline, scale);
            assert!(snap.shelf_content_height > snap.body_clip.h);

            let cards: Vec<&LayoutItem> = snap
                .items
                .iter()
                .filter(|item| matches!(item.target, Some(HitTarget::ShelfCard(_))))
                .collect();
            assert!(!cards.is_empty());
            for card in &cards {
                assert!(
                    card.rect.x >= snap.body_clip.x - 0.01
                        && card.rect.x + card.rect.w <= snap.body_clip.x + snap.body_clip.w + 0.01,
                    "card escaped horizontal body_clip at scale {scale}: {card:?} vs {:?}",
                    snap.body_clip
                );
                assert!(
                    card.rect.y + card.rect.h > snap.body_clip.y
                        && card.rect.y < snap.body_clip.y + snap.body_clip.h,
                    "non-visible card emitted at scale {scale}: {card:?}"
                );
            }

            // Ensure card remove button sits inside its card and wins hit-testing.
            let remove_item = snap
                .items
                .iter()
                .find(|item| matches!(item.target, Some(HitTarget::ShelfCardRemove(0))))
                .expect("card 0 remove button should be present");
            let card_item = snap
                .items
                .iter()
                .find(|item| matches!(item.target, Some(HitTarget::ShelfCard(0))))
                .expect("card 0 should be present");
            assert!(remove_item.rect.x >= card_item.rect.x);
            assert!(remove_item.rect.x + remove_item.rect.w <= card_item.rect.x + card_item.rect.w);
            assert!(remove_item.rect.y >= card_item.rect.y);
            assert!(remove_item.rect.y + remove_item.rect.h <= card_item.rect.y + card_item.rect.h);

            let rx = remove_item.rect.x + remove_item.rect.w * 0.5;
            let ry = remove_item.rect.y + remove_item.rect.h * 0.5;
            assert_eq!(hit_test(&snap, rx, ry), Some(HitTarget::ShelfCardRemove(0)));

            let cx = card_item.rect.x + 8.0 * scale;
            let cy = card_item.rect.y + card_item.rect.h * 0.5;
            assert_eq!(hit_test(&snap, cx, cy), Some(HitTarget::ShelfCard(0)));
        }
    }

    #[test]
    fn scrolled_shelf_clamps_offset_and_never_hit_tests_outside_body_clip() {
        let mut state = NotchState::fixture_expanded_shelf_with_25_long_unicode_items();
        let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 1.0, 1.0);
        let initial = compute_layout(&state, &outline, 1.0);

        state.shelf_scroll_y = 9999.0;
        let bottom = compute_layout(&state, &outline, 1.0);
        assert_ne!(initial.items, bottom.items);
        let last_card = bottom
            .items
            .iter()
            .find(|item| matches!(item.target, Some(HitTarget::ShelfCard(24))))
            .expect("last card should be visible when scrolled to bottom");
        assert!(
            last_card.rect.y + last_card.rect.h <= bottom.body_clip.y + bottom.body_clip.h + 0.5
        );

        // Clicking on header area must never hit a scrolled shelf card.
        let header_y = outline.body_height * 0.08;
        let hit = hit_test(&bottom, outline.body_left + 30.0, header_y);
        assert!(!matches!(
            hit,
            Some(HitTarget::ShelfCard(_) | HitTarget::ShelfCardRemove(_))
        ));
    }

    #[test]
    fn empty_shelf_hides_clear_and_emits_drop_zone() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::DragEnter, 0);
        let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 1.0, 1.0);
        let snap = compute_layout(&state, &outline, 1.0);
        assert_eq!(snap.header_hit_rects().len(), 4); // Shelf, Music, Stats, Select
        assert!(snap.items.iter().any(|i| matches!(
            i.role,
            LayoutRole::ShelfDropZone {
                is_drag_hover: true,
                empty: true
            }
        )));
    }

    #[test]
    fn music_and_stats_tabs_and_compact_pill_produce_expected_targets() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(
            AppEvent::MediaUpdated(MediaState {
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                source_app: "Spotify".to_string(),
                is_playing: true,
                has_session: true,
                thumbnail_key: None,
            }),
            0,
        );
        state.handle_event(
            AppEvent::StatsUpdated(StatsState {
                cpu_percent: 23.4,
                ram_percent: 61.2,
                ram_used_gb: 4.8,
                ram_total_gb: 7.9,
                battery_percent: Some(84),
                is_charging: true,
                clock_text: "14:25".to_string(),
                date_text: "Tue, Dec 22".to_string(),
            }),
            0,
        );

        let compact_outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 0.0, 1.0);
        let compact = compute_layout(&state, &compact_outline, 1.0);
        assert!(compact.compact_left.w > 0.0 && compact.compact_right.w > 0.0);
        assert!(!compact.compact_left.overlaps(&compact.compact_right));
        assert_eq!(
            hit_test(
                &compact,
                (compact_outline.body_left + compact_outline.body_right) * 0.5,
                compact_outline.body_height * 0.5
            ),
            Some(HitTarget::CompactPill)
        );

        state.handle_event(AppEvent::DragEnter, 10);
        state.handle_event(AppEvent::SelectTab(ActiveTab::Music), 20);
        let expanded_outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 1.0, 1.0);
        let music = compute_layout(&state, &expanded_outline, 1.0);
        for target in [
            HitTarget::MediaPrev,
            HitTarget::MediaPlayPause,
            HitTarget::MediaNext,
        ] {
            let item = music
                .items
                .iter()
                .find(|i| i.target == Some(target))
                .expect("media control missing");
            assert_eq!(
                hit_test(
                    &music,
                    item.rect.x + item.rect.w * 0.5,
                    item.rect.y + item.rect.h * 0.5
                ),
                Some(target)
            );
        }

        state.handle_event(AppEvent::SelectTab(ActiveTab::Stats), 30);
        let stats = compute_layout(&state, &expanded_outline, 1.0);
        for role in [
            LayoutRole::StatsClockCard,
            LayoutRole::StatsBatteryCard,
            LayoutRole::StatsCpuCard,
            LayoutRole::StatsRamCard,
        ] {
            let item = stats
                .items
                .iter()
                .find(|i| i.role == role)
                .expect("stats card missing");
            assert!(item.rect.w > 0.0 && item.rect.h > 0.0);
            assert!(item.rect.x >= stats.body_clip.x - 0.01);
            assert!(item.rect.x + item.rect.w <= stats.body_clip.x + stats.body_clip.w + 0.01);
        }

        // Hidden phase returns empty layout.
        state.handle_event(AppEvent::FullscreenChanged(true), 40);
        let hidden = compute_layout(&state, &compact_outline, 1.0);
        assert!(hidden.items.is_empty());
        assert_eq!(hit_test(&hidden, 280.0, 10.0), None);
    }
}
