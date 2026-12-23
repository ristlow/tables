//! The window around the grid: the list of tables, the toolbar, the formula bar, and what floats
//! over them.

use rune::{
    Align, Color, Cx, El, GrowthSpec, Icon, LocalTime, PointerPress, PopupItem, PopupMenu,
    ScrollSpec, Side, Spring, Tx, col, el, icon, row, text, text_input,
};
use rune_kit::{Kit, Menu, MenuMetrics, ScrollBar};

use crate::actions;
use crate::app::{App, Popover, now_ms, now_serial};
use crate::edit::Place;
use crate::engine::tailwind::HUES;
use crate::engine::{Calc, Cell, Format, HAlign, Pos, Tint, Value, date, value};
use crate::grid;
use crate::store::Doc;
use crate::swipe;
use crate::theme::{PACE, Theme, font, icons, text_width, theme};

mod colors;
pub(crate) mod filter;

pub const BAR_H: f32 = 52.0;
const SIDEBAR_W: f32 = 248.0;
const LIST_PAD: f32 = 10.0;
/// How wide a table's row in the list is.
pub const ENTRY_W: f32 = SIDEBAR_W - 2.0 * LIST_PAD;

pub fn view(app: &App, cx: &mut Cx<App>) -> El {
    // Presses in the toolbar leave the keyboard with the grid.
    cx.keyboard_focus_only();
    let dark = cx.system_dark();
    #[cfg(unix)]
    app.dark.set(dark);
    let t = theme(dark);
    let mut kit = Kit::neutral(dark);
    kit.c.bg_accent = t.accent;
    kit.metrics.menu = Some(MenuMetrics {
        padding: 4.0,
        separator_above: 4.0,
        separator_below: 4.0,
        fill: Some(t.panel),
        ..MenuMetrics::kit(&kit)
    });
    let hair = if cx.env().scale >= 1.5 { 0.5 } else { 1.0 };
    let lights = cx.titlebar_inset();

    let mut main = col().key("main").grow(1.0).min_w(0.0).h_full().fill(t.bg);
    let inset = if app.sidebar { 0.0 } else { lights };
    if !app.has_table() {
        let mut bar = row()
            .key("empty-bar")
            .w_full()
            .h(BAR_H)
            .pl(inset + 12.0)
            .items_center()
            .window_drag();
        if !app.sidebar {
            bar = bar.child(
                icon_button(&t, "show-sidebar", "Show Sidebar", &icons::SIDEBAR, false)
                    .on_press(command("sidebar")),
            );
        }
        main = main.child(bar).child(
            col()
                .key("empty")
                .grow(1.0)
                .w_full()
                .center()
                .gap(8.0)
                .pb(BAR_H)
                .child(text("No Tables").font(font(16.0, 600.0)).color(t.muted))
                .child(
                    button(&t, "create-first", "New Table")
                        .px(10.0)
                        .child(text("New Table").font(font(13.0, 500.0)).color(t.accent))
                        .on_press(command("new")),
                ),
        );
    } else {
        let refs = grid::References::new(app, &t);
        main = main
            .child(toolbar(app, &t, inset))
            .child(formula_bar(app, &t, hair, &refs))
            .child(grid::view(app, &t, &kit, hair, &refs));
    }
    let mut root = row()
        .w_full()
        .h_full()
        .fill(t.bg)
        .on_paste(|s: &mut App, text: &str, tx: &mut Tx| s.paste(text, tx));
    if app.sidebar {
        root = root.child(sidebar(app, &t, &kit, hair, lights));
    }
    root = root.child(main);
    if app.has_table()
        && let Some(pill) = summary(app, &t)
    {
        root = root.child(pill);
    }
    if app.editing.is_some() {
        root = root.children(assist(app, &t, &kit));
    }
    if let Some(p) = app.popover {
        root = root.child(
            el().key("popover-scrim")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .hover_passes_below()
                .on_press(|s: &mut App, tx: &mut Tx| {
                    if s.popover == Some(Popover::Filter) {
                        s.filter = None;
                        tx.blur();
                    }
                    colors::dismiss(s, tx);
                }),
        );
        root = root.child(match p {
            Popover::Filter => filter::panel_view(app, &t, &kit),
            #[cfg(unix)]
            Popover::Agents => agents(app, &t, hair, cx),
            #[cfg(not(target_arch = "wasm32"))]
            Popover::Sync(i) => sync_panel(app, &t, i),
            Popover::Conditional { comparison, .. } => colors::conditional(app, &t, p, comparison),
            Popover::TextColor | Popover::Fill | Popover::FormulaColor { .. } => {
                palette(app, &t, p)
            }
        });
        if app.more_colors
            && matches!(
                p,
                Popover::TextColor
                    | Popover::Fill
                    | Popover::FormulaColor { .. }
                    | Popover::Conditional { .. }
            )
        {
            root = root.child(tailwind(app, &t, p));
        }
    }
    if let Some(req) = &app.menu {
        let mut layer = Vec::new();
        Menu::from_popup_menu(
            "menu",
            req,
            |s: &mut App, picked: Option<&str>, tx: &mut Tx| {
                s.menu = None;
                tx.resolve_popup_menu(picked);
            },
        )
        .build(&kit, &mut layer);
        root = root.children(layer);
    }
    root.time_scale(PACE)
}

fn button(t: &Theme, key: &str, label: &str) -> El {
    el().key(key.to_string())
        .role("button")
        .label(label.to_string())
        .help(label.to_string())
        .focusable(true)
        .h(28.0)
        .min_w(28.0)
        .center()
        .radius(7.0)
        .hover(t.hover)
        .press(t.press)
}

fn icon_button(t: &Theme, key: &str, label: &str, glyph: &'static Icon, on: bool) -> El {
    let b =
        button(t, key, label).child(icon(glyph, 18.0).color(if on { t.accent } else { t.muted }));
    if on { b.fill(t.accent.alpha(0.13)) } else { b }
}

fn command(id: &'static str) -> impl Fn(&mut App, &mut Tx) {
    move |s, tx| {
        s.command(id, tx);
    }
}

fn open_menu(tx: &mut Tx, menu: PopupMenu, anchor: &str) {
    tx.popup_menu(menu, anchor, |s: &mut App, id, tx| {
        if let Some(id) = id {
            s.command(id, tx);
        }
    });
}

// The list of tables

fn sidebar(app: &App, t: &Theme, kit: &Kit, hair: f32, lights: f32) -> El {
    let top = row()
        .w_full()
        .h(BAR_H)
        .items_center()
        .pl(if lights > 0.0 { lights + 8.0 } else { 18.0 })
        .pr(12.0)
        .gap(2.0)
        .window_drag()
        .child(if lights > 0.0 {
            el().grow(1.0)
        } else {
            text("Tables")
                .font(font(15.0, 600.0))
                .color(t.text)
                .grow(1.0)
        })
        .child(
            icon_button(t, "hide-sidebar", "Hide Sidebar", &icons::SIDEBAR, false)
                .on_press(command("sidebar")),
        )
        .child(icon_button(t, "new", "New Table", &icons::COMPOSE, false).on_press(command("new")));

    let query = &app.search.text;
    let mut search = row()
        .mx(12.0)
        .mb(8.0)
        .h(30.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(8.0)
        .fill(t.field)
        .child(icon(&icons::SEARCH, 15.0).color(t.muted))
        .child(
            text_input(&app.search, font(13.0, 400.0))
                .key("search")
                .label("Search tables")
                .placeholder("Search", t.muted)
                .single_line()
                .color(t.text)
                .caret(t.accent, t.accent.alpha(0.25))
                .align_y(Align::Center)
                .no_focus_ring()
                .grow(1.0)
                .h_full()
                .on_edit(|s: &mut App| &mut s.search)
                .on_submit(|s: &mut App, tx| {
                    if s.showing_deleted {
                        return;
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    let first = s.listed().min_by_key(|d| s.location(&d.id));
                    #[cfg(target_arch = "wasm32")]
                    let first = s.listed().next();
                    if let Some(id) = first.map(|d| d.id.clone()) {
                        s.select_doc(&id, tx);
                    }
                }),
        );
    if !query.is_empty() {
        search = search.child(
            el().key("clear-search")
                .role("button")
                .label("Clear search")
                .size(18.0, 18.0)
                .center()
                .radius(9.0)
                .hover(t.hover)
                .child(icon(&icons::CLOSE, 13.0).color(t.muted))
                .on_press(|s: &mut App| s.search.clear()),
        );
    }

    let today = today();
    let rows: Vec<El> = if app.showing_deleted {
        let now = now_ms();
        (app.deleted.iter())
            .filter(|g| app.listed().any(|d| d.id == g.doc.id))
            .map(|g| deleted_entry(app, t, &g.doc, g.days_left(now)))
            .collect()
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        let rows = groups(app, t, today);
        #[cfg(target_arch = "wasm32")]
        let rows = app
            .listed()
            .map(|d| entry(app, t, d, d.id == app.doc().id, today))
            .collect();
        rows
    };
    let mut list = col()
        .key("list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(LIST_PAD)
        .pb(12.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        });
    list = if rows.is_empty() {
        list.child(
            text("No matches")
                .font(font(13.0, 400.0))
                .color(t.muted)
                .align(Align::Center)
                .w_full()
                .mt(24.0),
        )
    } else {
        list.children(rows)
    };

    let mut bottom = row().mx(LIST_PAD).mb(8.0).gap(2.0).items_center();
    #[cfg(not(target_arch = "wasm32"))]
    {
        if app.link.places.len() > 1 {
            let warning = app.link.places.iter().any(|p| p.hidden && p.warning());
            let (glyph, ink) = if warning {
                (&icons::WARNING, t.warning)
            } else {
                (&icons::FOLDER, t.muted)
            };
            bottom = bottom.child(
                footer_button(t, "locations", "Locations", glyph, "Locations".into(), ink)
                    .child(icon(&icons::CHEVRON, 13.0).color(ink))
                    .help("Show or hide locations in the sidebar")
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        open_menu(tx, s.locations_menu(), "locations");
                    }),
            );
        }
        bottom = bottom.child(el().grow(1.0));
    }
    #[cfg(target_arch = "wasm32")]
    {
        bottom = bottom.child(el().grow(1.0));
    }
    if !app.deleted.is_empty() {
        let on = app.showing_deleted;
        let count = app.deleted.len().to_string();
        // Tinted like the toolbar's buttons that are on.
        let ink = if on { t.accent } else { t.muted };
        let mut deleted = footer_button(
            t,
            "recently-deleted",
            "Recently Deleted",
            &icons::TRASH,
            count,
            ink,
        )
        .help("Recently Deleted")
        .on_press(command("deleted"));
        if on {
            deleted = deleted.checked(true).fill(selected_fill(t));
        }
        bottom = bottom.child(deleted);
    }
    #[cfg(unix)]
    let footer = [
        update_button(app, t).map(|b| b.mx(LIST_PAD)),
        agents_button(app, t).map(|b| b.mx(LIST_PAD)),
        Some(bottom),
    ];
    #[cfg(not(unix))]
    let footer = [Some(bottom)];
    let footer = footer.into_iter().flatten();
    row()
        .key("sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .fill(t.sidebar)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(top)
                .child(search)
                .children(app.showing_deleted.then(|| deleted_head(t)))
                .child(list.scroll_bar(kit))
                .children(footer),
        )
        .child(el().w(hair).h_full().fill(t.edge))
}

fn footer_button(
    t: &Theme,
    key: &str,
    label: &str,
    glyph: &'static Icon,
    shown: String,
    ink: Color,
) -> El {
    row()
        .key(key.to_string())
        .role("button")
        .label(label.to_string())
        .focusable(true)
        .h(28.0)
        .px(8.0)
        .gap(7.0)
        .items_center()
        .radius(6.0)
        .hover(t.hover)
        .child(icon(glyph, 15.0).color(ink))
        .child(text(shown).font(font(12.0, 400.0)).color(ink))
}

/// Offers a newer version once there is one.
#[cfg(unix)]
fn update_button(app: &App, t: &Theme) -> Option<El> {
    let version = app.updates.available.as_ref()?;
    let shown = if app.updates.installing {
        "Updating…".into()
    } else {
        format!("Update to {version}")
    };
    Some(
        footer_button(
            t,
            "update",
            &shown,
            &icons::DOWNLOAD,
            shown.clone(),
            t.accent,
        )
        .on_press(|s: &mut App| s.updates.install()),
    )
}

/// Offers to connect the apps with agents found on this Mac. Without one there is nothing to offer.
#[cfg(unix)]
fn agents_button(app: &App, t: &Theme) -> Option<El> {
    let agents = &app.connect.agents;
    let on: Vec<&str> = (agents.iter().filter(|a| a.is_connected()))
        .map(|a| a.kind.name())
        .collect();
    let shown = if on.is_empty() {
        let found: Vec<&str> = agents.iter().map(|a| a.kind.name()).collect();
        format!("Connect {}", found.join(" or "))
    } else {
        format!("{} connected", on.join(" and "))
    };
    (!agents.is_empty()).then(|| {
        footer_button(t, "agents", &shown, &icons::SPARK, shown.clone(), t.muted)
            .on_press(command("agents"))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn groups(app: &App, t: &Theme, today: f64) -> Vec<El> {
    let searching = !app.search.text.trim().is_empty();
    let mut tables = vec![Vec::new(); app.link.places.len()];
    for d in app.listed() {
        tables[app.location(&d.id)].push(d);
    }
    let mut list = Vec::new();
    for places in app.link.groups(false) {
        let i = places[0];
        let count = places.iter().map(|&j| tables[j].len()).sum();
        if searching && count == 0 {
            continue;
        }
        let nested = places.len() > 1;
        if nested {
            list.push(heading(app, t, &places, count, false));
            if app.link.places[i].folded && !searching {
                continue;
            }
        }
        for j in places {
            if !searching || !tables[j].is_empty() {
                list.push(group(app, t, today, j, &tables[j], nested));
            }
        }
    }
    list
}

/// Rune snaps box edges to device pixels. Keep the arms whole pixels wide and
/// meet at the centre without painting over it twice during the crossfade.
#[cfg(not(target_arch = "wasm32"))]
fn plus(ink: Color) -> El {
    el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .shape_with(move |[w, h], scale| {
            let stroke = (1.4 * scale).round().max(1.0) / scale;
            let arm = (5.5 * scale).round() / scale;
            let r = stroke / 2.0;
            let (x, y) = (w / 2.0 - r, h / 2.0 - r);
            rune::Shape::new()
                .rounded_rect([x - arm, y, 2.0 * arm + stroke, stroke], r, ink)
                .rounded_rect_corners([x, y - arm, stroke, arm], [r, r, 0.0, 0.0], ink)
                .rounded_rect_corners([x, y + stroke, stroke, arm], [0.0, 0.0, r, r], ink)
        })
}

/// A drive with one folder shows its tables directly. With more, each folder has a heading.
#[cfg(not(target_arch = "wasm32"))]
fn heading(app: &App, t: &Theme, places: &[usize], count: usize, nested: bool) -> El {
    let i = places[0];
    let place = &app.link.places[i];
    let parent = places.len() > 1;
    let searching = !app.search.text.trim().is_empty();
    let open = searching || if parent { !place.folded } else { !place.closed };
    let glyph = if place.dir.is_none() {
        &icons::LAPTOP
    } else if !nested && place.root.is_some() {
        &icons::CLOUD
    } else {
        &icons::FOLDER
    };
    let title = if nested {
        place.folder()
    } else {
        place.name.clone()
    };
    let key = if parent {
        format!("drive-{i}")
    } else {
        format!("place-{i}")
    };
    let over = app.link.over.as_ref() == Some(&key);
    let ink = if over { t.accent } else { t.muted };
    let unit = if count == 1 { "table" } else { "tables" };
    // The disclosure arrow borrows the icon's spot, so the name never moves.
    let mut mark = el().key(format!("icon-{key}")).size(24.0, 26.0);
    let symbol = icon(glyph, 16.0).absolute(4.0, 5.0).color(ink);
    mark = if searching || app.link.dragging {
        mark.child(symbol)
    } else {
        mark.hover_group_pointer()
            .child(
                symbol
                    .group_opacity(1.0, 0.0)
                    .group_focus_within(key.clone()),
            )
            .child(
                icon(&icons::CHEVRON, 16.0)
                    .absolute(4.0, 5.0)
                    .color(ink)
                    .rotate(if open {
                        0.0
                    } else {
                        -std::f32::consts::FRAC_PI_2
                    })
                    .group_opacity(0.0, 1.0)
                    .group_focus_within(key.clone()),
            )
    };
    let mut name = row()
        .key(key)
        .role("button")
        .label(format!("{title}, {count} {unit}"))
        .expanded(open)
        .focusable(true)
        .grow(1.0)
        .min_w(0.0)
        .h(27.0)
        .items_center()
        .px(4.0)
        .gap(2.0)
        .radius(6.0)
        .child(mark)
        .child(
            text(if nested {
                title.clone()
            } else {
                app.link.heading(i)
            })
            .key(format!("name-{i}-{parent}"))
            .font(font(12.0, if nested { 500.0 } else { 600.0 }))
            .color(ink)
            .truncate()
            .help_when_truncated(if app.link.dragging { "" } else { &title })
            .grow(1.0)
            .min_w(0.0),
        );
    if !searching && !app.link.dragging {
        name = name.hover(t.hover).on_press(move |s: &mut App| {
            if parent {
                s.fold_drive(i);
            } else {
                s.toggle_place(i);
            }
        });
    }
    let members = places.to_vec();
    let mut head = row()
        .w_full()
        .h(32.0)
        .gap(2.0)
        .items_center()
        .on_secondary_press(move |s: &mut App, at: PointerPress, tx: &mut Tx| {
            s.location_menu(&members, nested, at, tx);
        })
        .child(name);
    if over {
        head = head.radius(8.0).fill(t.accent.alpha(0.12));
    }
    let label = format!("New Table in {title}");
    let (key, count_key) = if parent {
        (format!("new-drive-{i}"), format!("drive-count-{i}"))
    } else {
        (format!("new-in-{i}"), format!("count-{i}"))
    };
    let fade = rune::Curve::tween_proportional(0.125 * PACE, rune::Easing::EASE);
    let mut add = button(t, &key, &label)
        .hover_group()
        .hover_motion(fade, fade);
    if parent || place.watching || place.dir.is_none() {
        add = add.child(
            text(count.to_string())
                .key(count_key)
                .font(font(11.0, 400.0))
                .color(ink)
                .px(4.0)
                .group_opacity(1.0, 0.0),
        );
    }
    let add = add.child(plus(ink).group_opacity(0.0, 1.0));
    let add = if app.link.dragging { add.inert() } else { add };
    let targets = places.to_vec();
    head = head.child(add.on_press(move |s: &mut App, tx: &mut Tx| {
        if parent {
            let menu = s.folder_menu(&targets, None);
            tx.popup_menu(menu, key.clone(), |s: &mut App, picked, tx| {
                if let Some(j) = picked.and_then(|id| id.parse().ok()) {
                    s.new_in(j, "", Default::default(), tx);
                }
            });
        } else {
            s.new_in(i, "", Default::default(), tx);
        }
    }));
    let warning = places
        .iter()
        .copied()
        .find(|&j| app.link.places[j].warning());
    if let Some(j) = warning
        && (!parent || !open)
    {
        let label = format!("Sync paused in {}", app.link.title(j));
        let on = app.popover == Some(Popover::Sync(j));
        let warning = button(t, &format!("warning-{j}"), &label)
            .expanded(on)
            .child(icon(&icons::WARNING, 16.0).color(t.warning))
            .on_press(move |s: &mut App, tx: &mut Tx| {
                s.settle(tx);
                s.popover = Some(Popover::Sync(j));
            });
        head = head.child(if app.link.dragging {
            warning.inert()
        } else if on {
            warning.fill(t.warning.alpha(0.13))
        } else {
            warning
        });
    }
    if parent {
        let folders = places.to_vec();
        let destinations = places.to_vec();
        head = head
            .accepts_payload(move |s: &App, payload| {
                payload.downcast_ref::<String>().is_some_and(|id| {
                    let from = s.location(id);
                    destinations
                        .iter()
                        .any(|&j| j != from && !s.link.places[j].empty)
                })
            })
            .on_payload_hover(move |s: &mut App, hover, tx| {
                s.link.over = hover.over().then(|| format!("drive-{i}"));
                tx.instant();
                if hover.over() && s.link.places[i].folded {
                    s.fold_drive(i);
                }
            })
            .on_payload_drop_as(move |s: &mut App, id: &String, _, tx| {
                let id = id.clone();
                let copy = tx.mods().alt;
                let menu = s.folder_menu(&folders, Some(&id));
                tx.popup_menu(
                    menu,
                    format!("drive-{i}"),
                    move |s: &mut App, picked, tx| {
                        if let Some(j) = picked.and_then(|id| id.parse().ok()) {
                            s.transfer(&id, j, copy, tx);
                        }
                    },
                );
            });
    }
    head
}

#[cfg(not(target_arch = "wasm32"))]
fn group(app: &App, t: &Theme, today: f64, i: usize, docs: &[&Doc], nested: bool) -> El {
    let place = &app.link.places[i];
    let open = !app.search.text.trim().is_empty() || !place.closed;
    let head = heading(app, t, &[i], docs.len(), nested);
    let mut group = col()
        .key(format!("group-{i}"))
        .w_full()
        .gap(2.0)
        .radius(8.0)
        .child(head);
    if !place.empty {
        group = group
            .accepts_payload(move |s: &App, payload| {
                payload
                    .downcast_ref::<String>()
                    .is_some_and(|id| s.location(id) != i)
            })
            .on_payload_hover(move |s: &mut App, hover, tx| {
                s.link.over = hover.over().then(|| format!("place-{i}"));
                tx.instant();
            })
            .on_payload_drop_as(move |s: &mut App, id: &String, _, tx| {
                s.transfer(id, i, tx.mods().alt, tx);
            });
    }
    if !open {
        return group;
    }
    group.children(
        docs.iter()
            .map(|d| entry(app, t, d, d.id == app.doc().id, today)),
    )
}

/// The fill of the open table's row in the list.
fn selected_fill(t: &Theme) -> Color {
    t.accent.alpha(if t.dark { 0.28 } else { 0.18 })
}

fn entry(app: &App, t: &Theme, d: &Doc, open: bool, today: f64) -> El {
    let title = if open {
        app.title.text.trim()
    } else {
        d.title.as_str()
    };
    let title = if title.is_empty() { "Untitled" } else { title };
    let (id, menu_id) = (d.id.clone(), d.id.clone());
    let preview = preview(app, d, open);
    let e = col()
        .key(format!("table-{}", d.id))
        .role("button")
        .label(format!("{title}, {preview}"))
        .focusable(true)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(2.0)
        .radius(8.0)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if s.swipe.is_open(&id) {
                s.swipe.close();
            } else {
                s.select_doc(&id, tx);
                tx.focus(format!("table-{id}"), false);
            }
        })
        .on_secondary_press(move |s: &mut App, at: PointerPress, tx: &mut Tx| {
            let id = menu_id.clone();
            s.menu_table = Some(id.clone());
            let menu = PopupMenu::new()
                .item(PopupItem::new("new", "New Table"))
                .item(PopupItem::new("duplicate", "Duplicate Table"))
                .separator();
            #[cfg(not(target_arch = "wasm32"))]
            let menu = s.transfer_menu(&id, menu);
            let menu = menu.item(PopupItem::new("delete", "Delete").destructive(true));
            tx.popup_menu(menu, at, move |s: &mut App, picked, tx| {
                s.menu_table = None;
                match picked {
                    Some("new") => {
                        #[cfg(not(target_arch = "wasm32"))]
                        let place = s.location(&id);
                        #[cfg(target_arch = "wasm32")]
                        let place = 0;
                        s.new_in(place, "", Default::default(), tx);
                    }
                    Some("duplicate") => s.duplicate_doc(&id, tx),
                    Some("delete") => s.delete_doc(&id, tx),
                    #[cfg(not(target_arch = "wasm32"))]
                    Some(action) => s.transfer_pick(&id, action, tx),
                    _ => {}
                }
            });
        })
        .child(text(title).font(font(13.0, 600.0)).color(t.text).truncate())
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(
                    text(when(d.modified, today))
                        .font(font(12.0, 400.0))
                        .color(t.text),
                )
                .child(
                    text(preview)
                        .font(font(12.0, 400.0))
                        .color(if open { t.secondary } else { t.muted })
                        .truncate()
                        .grow(1.0),
                ),
        );
    #[cfg(not(target_arch = "wasm32"))]
    let e = e
        .drag_payload(d.id.clone())
        .drag_preview_label(title.to_string())
        .drag_ghost_offset(10.0, 8.0)
        .on_payload_drag_start(|s: &mut App, _, tx| {
            s.link.dragging = true;
            tx.instant();
        })
        .on_payload_drag_end(|s: &mut App, _, tx| {
            s.link.dragging = false;
            s.link.over = None;
            tx.instant();
        });
    #[cfg(not(target_arch = "wasm32"))]
    let dropping = app.link.dragging;
    #[cfg(target_arch = "wasm32")]
    let dropping = false;
    let e = if open {
        e.fill(selected_fill(t))
    } else if app.menu_table.as_ref() == Some(&d.id) {
        e.border(1.5, t.accent)
    } else if dropping {
        e
    } else {
        e.hover(t.hover)
    };
    swipeable(app, d, e)
}

/// What can be done to a deleted table, from its menu or its swipe.
fn deleted_menu() -> PopupMenu {
    PopupMenu::new()
        .item(PopupItem::new("recover", "Recover"))
        .separator()
        .item(PopupItem::new("purge", "Delete Permanently").destructive(true))
}

fn deleted_pick(s: &mut App, id: &str, picked: Option<&str>, tx: &mut Tx) {
    match picked {
        Some("recover") => s.restore(id, tx),
        Some("purge") => purge_asking(s, id, tx),
        _ => {}
    }
}

/// Deletes a deleted table for good once the person says so, as Notes asks. Where there is no
/// native alert to ask with, as in tests and browsers, it deletes straight away.
fn purge_asking(s: &mut App, id: &str, tx: &mut Tx) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let answer =
            rune::MessageDialog::new("Are you sure you want to delete the table permanently?")
                .detail("You cannot undo this action.")
                .button(rune::MessageButton::default_action("Delete"))
                .button(rune::MessageButton::cancel("Cancel"))
                .try_show();
        if answer.is_supported() && answer.clicked() != Some(0) {
            return;
        }
    }
    s.purge(id, tx);
}

/// Above the deleted tables: what they are, and how long they're kept.
fn deleted_head(t: &Theme) -> El {
    col()
        .w_full()
        .px(2.0 * LIST_PAD)
        .pt(2.0)
        .pb(8.0)
        .gap(2.0)
        .child(
            text("Recently Deleted")
                .font(font(15.0, 600.0))
                .color(t.text),
        )
        .child(
            text("Deleted for good after 30 days.")
                .font(font(12.0, 400.0))
                .color(t.muted)
                .wrap(),
        )
}

/// A deleted table in the list, with how long it has left.
fn deleted_entry(app: &App, t: &Theme, d: &Doc, days: i64) -> El {
    let title = if d.title.is_empty() {
        "Untitled"
    } else {
        d.title.as_str()
    };
    let left = if days == 1 {
        "1 day left".into()
    } else {
        format!("{days} days left")
    };
    #[cfg(target_arch = "wasm32")]
    let preview = preview(app, d, false);
    #[cfg(not(target_arch = "wasm32"))]
    let preview = app.link.title(app.location(&d.id));
    let (id, menu_id, key) = (d.id.clone(), d.id.clone(), format!("table-{}", d.id));
    let e = col()
        .key(key.clone())
        .role("button")
        .label(format!("{title}, {left}, {preview}"))
        .focusable(true)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(2.0)
        .radius(8.0)
        .hover(t.hover)
        .on_press(move |s: &mut App, tx: &mut Tx| {
            if s.swipe.is_open(&id) {
                s.swipe.close();
                return;
            }
            let id = id.clone();
            tx.popup_menu(
                deleted_menu(),
                key.clone(),
                move |s: &mut App, picked, tx| {
                    deleted_pick(s, &id, picked, tx);
                },
            );
        })
        .on_secondary_press(move |_: &mut App, at: PointerPress, tx: &mut Tx| {
            let id = menu_id.clone();
            tx.popup_menu(deleted_menu(), at, move |s: &mut App, picked, tx| {
                deleted_pick(s, &id, picked, tx);
            });
        })
        .child(text(title).font(font(13.0, 600.0)).color(t.text).truncate())
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(text(left).font(font(12.0, 400.0)).color(t.text))
                .child(
                    text(preview)
                        .font(font(12.0, 400.0))
                        .color(t.muted)
                        .truncate()
                        .grow(1.0),
                ),
        );
    swipeable(app, d, e)
}

/// A row in the list with buttons waiting at its right edge, which a swipe to the left uncovers
/// in place, as in Notes. Past them Delete stretches, and in the list of tables a long swipe
/// deletes: the other button dims and the trash slides to Delete's left end to say so.
fn swipeable(app: &App, d: &Doc, row_el: El) -> El {
    let deleted = app.showing_deleted;
    let x = app.swipe.offset(&d.id);
    let shown = app.swipe.is_open(&d.id);
    let armed = app.swipe.is_armed(&d.id);
    let uncovered = (-x).max(0.0);
    let delete_w = (uncovered - swipe::BUTTON_W).max(swipe::BUTTON_W);
    // Delete sits against the right edge, and the other button left of it.
    let button = |name: &str, glyph, face: u32, act: fn(&mut App, &str, &mut Tx)| {
        let id = d.id.clone();
        let (w, from) = match name {
            "Delete" => (delete_w, 0.0),
            _ => (swipe::BUTTON_W, swipe::BUTTON_W),
        };
        // A circle grows and fades in as the row slides off its place.
        let grown = ((uncovered - from - 8.0) / (swipe::BUTTON_W - 16.0)).clamp(0.0, 1.0);
        let pill = w - swipe::BUTTON_W + swipe::CIRCLE;
        let mut face = row()
            .key(format!("{name}-{id}"))
            .role("button")
            .label(name.to_string())
            .help(name.to_string())
            .w(pill)
            .h(swipe::CIRCLE)
            .items_center()
            .radius(swipe::CIRCLE / 2.0)
            .fill(Color::srgb(face))
            .press(Color::srgba(0x0000_0026))
            .scale(grown)
            .opacity(grown)
            .child(icon(glyph, 16.0).color(Color::srgb(0xFF_FFFF)))
            .on_press(move |s: &mut App, tx: &mut Tx| act(s, &id, tx));
        // The glyph sits where it would in a circle at the pill's left end once armed.
        face = face.pl(if armed && from == 0.0 {
            (swipe::CIRCLE - 16.0) / 2.0
        } else {
            (pill - 16.0) / 2.0
        });
        if armed && from > 0.0 {
            face = face.opacity(grown * 0.5);
        }
        row().w(w).h_full().center().child(face)
    };
    let (first, last) = if deleted {
        (
            button("Recover", &icons::RECOVER, 0x00_7AFF, App::restore),
            button("Delete", &icons::TRASH, 0xFF_3B30, purge_asking),
        )
    } else {
        (
            button("Duplicate", &icons::COPY, 0x8E_8E93, App::duplicate_doc),
            button("Delete", &icons::TRASH, 0xFF_3B30, App::delete_doc),
        )
    };
    // The buttons keep their places against the right edge, cut to what the row has uncovered.
    let tray_w = swipe::BUTTON_W + delete_w;
    let tray = row()
        .absolute(uncovered - tray_w, 0.0)
        .w(tray_w)
        .h_full()
        .child(first)
        .child(last);
    let mut buttons = el()
        .absolute(ENTRY_W - uncovered, 0.0)
        .w(uncovered)
        .h_full()
        .clip_soft(0.0)
        .child(tray);
    if !shown {
        buttons = buttons.a11y_hidden();
    }
    let id = d.id.clone();
    el().key(format!("row-of-{}", d.id))
        .w_full()
        .clip_soft(0.0)
        .on_wheel(move |s: &mut App, ev, tx| s.swipe_wheel(&id, !deleted, ev, tx))
        .child(row_el.offset(x, 0.0))
        .child(buttons)
}

/// The first words in a table, under its title in the list.
fn preview(app: &App, d: &Doc, open: bool) -> String {
    let words = grid_words(app, d, open);
    if words.is_empty() {
        "Empty table".into()
    } else {
        words.join(", ")
    }
}

/// What the first cells of column A show, formulas included.
fn grid_words(app: &App, d: &Doc, open: bool) -> Vec<String> {
    let sheet = &d.sheet;
    let first = u32::from(sheet.header);
    let cells: Vec<Pos> = (first..sheet.used().1.min(first + 8))
        .map(|r| Pos::new(0, r))
        .collect();
    // Only the open table has results; another needs its own only when formulas fill column A.
    let own;
    let calc = if open {
        Some(&app.calc)
    } else if cells
        .iter()
        .any(|p| sheet.cell(*p).is_some_and(Cell::is_formula))
    {
        own = {
            let mut c = Calc::default();
            c.run(sheet, now_serial());
            c
        };
        Some(&own)
    } else {
        None
    };
    cells
        .into_iter()
        .map(|p| calc.map_or_else(|| sheet.input(p).to_string(), |c| c.display(sheet, p)))
        .filter(|s| !s.trim().is_empty())
        .take(3)
        .collect()
}

fn local_serial(ms: i64) -> f64 {
    let l = LocalTime::at(ms);
    date::serial(i64::from(l.year), i64::from(l.month), i64::from(l.day))
}

fn today() -> f64 {
    local_serial(now_ms())
}

/// The time today, then Yesterday, the weekday, and the date, as Notes dates its list.
fn when(ms: i64, today: f64) -> String {
    let day = local_serial(ms);
    match (today - day) as i64 {
        ..=0 => {
            let l = LocalTime::at(ms);
            format!(
                "{}:{:02} {}",
                (l.hour + 11) % 12 + 1,
                l.minute,
                if l.hour < 12 { "AM" } else { "PM" }
            )
        }
        1 => "Yesterday".into(),
        2..=6 => date::pattern(day, "dddd").unwrap_or_default(),
        _ => date::pattern(day, "m/d/yy").unwrap_or_default(),
    }
}

// The toolbar

fn toolbar(app: &App, t: &Theme, lights: f32) -> El {
    let style = app.style();
    let computed = app.calc.values().get(&app.sel().active);
    let align = style.align.or(computed.map(|c| match c.value {
        Value::Num(_) => HAlign::Right,
        Value::Bool(_) | Value::Err(_) => HAlign::Center,
        _ => HAlign::Left,
    }));
    let mut left = row().grow(1.0).min_w(0.0).items_center().gap(8.0);
    if !app.sidebar {
        left = left.child(
            icon_button(t, "show-sidebar", "Show Sidebar", &icons::SIDEBAR, false)
                .on_press(command("sidebar")),
        );
    }
    // The title hugs the name, as Contacts does, so the empty toolbar beside it drags the window.
    // A field fit to its text leaves no room for the caret after the last letter and scrolls
    // the name aside to make some, so a hidden copy of the name, or of the placeholder when
    // it's empty, one caret wider, sets the width instead.
    let shown_title = if app.title.text.is_empty() {
        "Untitled"
    } else {
        app.title.text.as_str()
    };
    let title_width = text(shown_title)
        .font(font(15.0, 600.0))
        .truncate()
        .color(Color::TRANSPARENT)
        .pl(6.0)
        .pr(6.0 + 2.0)
        .h(0.0)
        .a11y_hidden();
    left = left.child(
        col().min_w(0.0).max_w(320.0).child(title_width).child(
            text_input(&app.title, font(15.0, 600.0))
                .key("title")
                .label("Table name")
                .placeholder("Untitled", t.faint)
                .single_line()
                .color(t.text)
                .caret(t.accent, t.accent.alpha(0.25))
                .align_y(Align::Center)
                .no_focus_ring()
                .h(28.0)
                .px(6.0)
                .radius(6.0)
                .hover(t.hover)
                .w_full()
                // The click that starts a rename selects the whole name, as in Finder and Pages, so
                // typing replaces it; once editing, clicks place the caret.
                .select_all_on_focus(true)
                .on_input_press(|s: &mut App, _, tx| {
                    if s.title.focused {
                        return false;
                    }
                    tx.focus("title", false);
                    true
                })
                .on_edit(|s: &mut App| &mut s.title)
                .on_submit(|s: &mut App, tx| {
                    s.rename(tx);
                    tx.blur();
                })
                .on_focus_change(|s: &mut App, on, tx| {
                    if !on {
                        s.rename(tx);
                    }
                }),
        ),
    );

    let format_name = match app.shown_format() {
        Format::Auto => "Automatic",
        Format::Number => "Number",
        Format::Currency => "Currency",
        Format::Percent => "Percent",
        Format::Date => "Date",
        Format::Text => "Plain Text",
    };
    let format = button(t, "format", "Number Format")
        .pl(10.0)
        .pr(5.0)
        .gap(2.0)
        .child(text(format_name).font(font(13.0, 500.0)).color(t.muted))
        .child(icon(&icons::CHEVRON, 14.0).color(t.muted))
        .on_press(|s: &mut App, tx: &mut Tx| open_menu(tx, actions::format_menu(s), "format"));
    let align_button = |key: &'static str, label: &str, glyph, a| {
        icon_button(t, key, label, glyph, align == Some(a)).on_press(command(key))
    };
    let swatch_button = |key: &'static str, label: &str, glyph, p: Popover, tint: Color| {
        button(t, key, label)
            .child(
                col()
                    .items_center()
                    .gap(1.0)
                    .child(icon(glyph, 15.0).color(t.muted))
                    .child(el().size(14.0, 3.0).radius(1.5).fill(tint)),
            )
            .on_press(move |s: &mut App| {
                s.popover = (s.popover != Some(p)).then_some(p);
                (s.more_colors, s.over_color) = (false, None);
            })
    };
    let gap = || el().w(10.0);
    row()
        .key("toolbar")
        .role("toolbar")
        .label("Formatting")
        .w_full()
        .h(BAR_H)
        .items_center()
        .pl(if lights > 0.0 { lights + 8.0 } else { 12.0 })
        .pr(12.0)
        .window_drag()
        .child(left)
        .child(
            // These follow the selection, so they change with it rather than after it.
            row()
                .instant_changes()
                .motion(Spring::NONE)
                .items_center()
                .gap(2.0)
                .child(format)
                .child(gap())
                .child(
                    icon_button(t, "bold", "Bold", &icons::BOLD, style.bold)
                        .on_press(command("bold")),
                )
                .child(
                    icon_button(t, "italic", "Italic", &icons::ITALIC, style.italic)
                        .on_press(command("italic")),
                )
                .child(swatch_button(
                    "text-color",
                    "Text Color",
                    &icons::LETTER,
                    Popover::TextColor,
                    style.color.map_or(t.text, |c| t.ink(c)),
                ))
                .child(swatch_button(
                    "fill-color",
                    "Fill Color",
                    &icons::BUCKET,
                    Popover::Fill,
                    style
                        .fill
                        .map_or(t.press, |c| t.fill(c).mix(t.ink(c), 0.35)),
                ))
                .child(gap())
                .child(align_button(
                    "left",
                    "Align Left",
                    &icons::LEFT,
                    HAlign::Left,
                ))
                .child(align_button(
                    "center",
                    "Align Center",
                    &icons::CENTER,
                    HAlign::Center,
                ))
                .child(align_button(
                    "right",
                    "Align Right",
                    &icons::RIGHT,
                    HAlign::Right,
                ))
                .child(gap())
                .child(
                    icon_button(t, "total", "Insert Total", &icons::SUM, false).on_press(
                        |_: &mut App, tx: &mut Tx| open_menu(tx, actions::total_menu(), "total"),
                    ),
                )
                .children((app.viewport[2] >= 600.0).then(|| {
                    let frozen = app.sheet().frozen > 0;
                    let label = if frozen {
                        "Unfreeze Columns"
                    } else {
                        "Freeze First Column"
                    };
                    row()
                        .gap(2.0)
                        .child(
                            icon_button(
                                t,
                                "filter",
                                "Filter Column",
                                &icons::FILTER,
                                !app.sheet().filters.is_empty(),
                            )
                            .on_press(command("filter")),
                        )
                        .child(
                            icon_button(t, "freeze", label, &icons::FREEZE, frozen)
                                .on_press(command("freeze")),
                        )
                }))
                .child(
                    icon_button(t, "more", "More", &icons::MORE, false).on_press(
                        |s: &mut App, tx: &mut Tx| open_menu(tx, actions::more_menu(s), "more"),
                    ),
                ),
        )
}

fn formula_bar(app: &App, t: &Theme, hair: f32, refs: &grid::References) -> El {
    let sel = app.sel();
    let r = sel.rect();
    let sheet = app.sheet();
    let all_rows = app.rows.count(r) == app.rows.len();
    let name = if r.is_single() {
        sel.active.to_string()
    } else if all_rows && r.cols() == sheet.cols() {
        "All".into()
    } else if all_rows {
        format!(
            "{}:{}",
            crate::engine::col_name(r.min.col),
            crate::engine::col_name(r.max.col)
        )
    } else if r.cols() == sheet.cols() {
        format!("{}:{}", r.min.row + 1, r.max.row + 1)
    } else {
        r.to_string()
    };
    let style = font(13.0, 400.0);
    let editing_here = app.editing.as_ref().is_some_and(|e| e.place == Place::Bar);
    let shown = if app.editing.is_some() && !app.picking() {
        app.input.text.as_str()
    } else {
        sheet.input(sel.active)
    };
    let input = if editing_here {
        text_input(&app.input, style)
            .key(Place::Bar.key())
            .label("Formula")
            .single_line()
            .color(t.text)
            .caret(t.accent, t.accent.alpha(0.25))
            .align_y(Align::Center)
            .no_focus_ring()
            .on_edit(|s: &mut App| &mut s.input)
            .on_input_key(App::edit_key)
    } else {
        text(shown.to_string())
            .key("bar")
            .label("Formula")
            .color(t.text)
            .font(style)
            .align_y(Align::Center)
    };
    let input = colors::formula(app, t, refs, shown, input);
    let input = if editing_here {
        input
    } else {
        // Inline links handle their own glyphs. The rest of the bar edits the formula.
        col()
            .child(input.w_full())
            .cursor(rune::Cursor::Text)
            .on_press(|s: &mut App, tx: &mut Tx| {
                if let Some(e) = &mut s.editing
                    && e.place != Place::Picker
                {
                    e.place = Place::Bar;
                    e.fresh = false;
                    tx.focus(Place::Bar.key(), false);
                } else {
                    s.begin_edit(Place::Bar, None, tx);
                }
            })
    };
    let issue = match app.calc.values().get(&sel.active).map(|c| &c.value) {
        Some(Value::Err(e)) if app.editing.is_none() => Some((e.explain(), t.danger)),
        _ if (app.editing.is_none() || app.picking())
            && app
                .calc
                .choices(sel.active)
                .is_some_and(|list| list.missing) =>
        {
            Some(("Selection no longer in list", t.warning))
        }
        _ => None,
    };
    let mut bar = row()
        .w_full()
        .min_h(32.0)
        .items_center()
        .child(
            text(name)
                .key("cell-name")
                .font(font(12.0, 500.0))
                .color(t.muted)
                .align(Align::Center)
                .align_y(Align::Center)
                .w(76.0)
                .truncate(),
        )
        .child(el().w(hair).h(16.0).fill(t.edge))
        .child(input.grow(1.0).min_w(0.0).px(10.0));
    if let Some((message, color)) = issue {
        bar = bar.child(
            text(message)
                .key("error")
                .font(font(12.0, 400.0))
                .color(color)
                .pr(14.0),
        );
    }
    col()
        .w_full()
        .child(el().w_full().h(hair).fill(t.edge))
        .child(bar)
        .child(el().w_full().h(hair).fill(t.edge))
        .instant_changes()
}

// Floating over the window

fn panel(t: &Theme) -> El {
    el().fill(t.panel)
        .radius(10.0)
        .border(
            if t.dark { 1.0 } else { 0.5 },
            if t.dark {
                t.edge
            } else {
                Color::srgba(0x0000_001F)
            },
        )
        .shadow(8.0, 28.0, t.shadow)
}

/// What the selected numbers come to.
fn summary(app: &App, t: &Theme) -> Option<El> {
    let r = app.sel().rect();
    if app.editing.is_some() {
        return None;
    }
    if r.is_single() && !app.sheet().filters.is_empty() {
        let start = u32::from(app.sheet().header);
        let end = app.sheet().used().1;
        let shown = app.rows.index(end).saturating_sub(start);
        let total = app.rows.data_count;
        return Some(
            panel(t)
                .key("clear-filters")
                .role("button")
                .label("Show All Rows")
                .help("Show All Rows")
                .anchored(grid::SCROLLER, Side::Bottom, Align::End, -46.0)
                .mr(18.0)
                .h(32.0)
                .px(12.0)
                .gap(6.0)
                .items_center()
                .radius(16.0)
                .child(icon(&icons::FILTER, 16.0).color(t.accent))
                .child(
                    text(format!("{shown} of {total} rows"))
                        .font(font(12.0, 500.0))
                        .color(t.text),
                )
                .child(icon(&icons::CLOSE, 14.0).color(t.muted))
                .on_press(command("clear-filters")),
        );
    }
    if r.is_single() {
        return None;
    }
    let s = app.calc.summary_where(r, |row| app.rows.visible(row));
    if s.filled < 2 {
        return None;
    }
    let shown = |n: f64| value::display(&Value::Num(n), s.format, None);
    let mut parts = Vec::new();
    if s.numbers > 1 && s.format != Format::Date {
        parts.push(("Sum", shown(s.sum)));
        let mean = s.sum / s.numbers as f64;
        let mean = if s.format == Format::Auto {
            value::general(value::round_half_up(mean, 2), 12)
        } else {
            shown(mean)
        };
        parts.push(("Average", mean));
    }
    parts.push(("Count", s.filled.to_string()));
    let pairs = parts.into_iter().map(|(name, v)| {
        row()
            .gap(5.0)
            .child(text(name).font(font(12.0, 400.0)).color(t.muted))
            .child(text(v).font(font(12.0, 600.0)).color(t.text))
    });
    Some(
        panel(t)
            .key("summary")
            .role("status")
            .label("Selection totals")
            .anchored(grid::SCROLLER, Side::Bottom, Align::End, -46.0)
            .mr(18.0)
            .h(32.0)
            .px(14.0)
            .gap(16.0)
            .items_center()
            .radius(16.0)
            .inert()
            .children(pairs),
    )
}

const SUGGESTION_H: f32 = 26.0;

fn suggestions(t: &Theme, anchor: &str, width: f32, rows: El) -> El {
    panel(t)
        .role("listbox")
        .anchored(anchor, Side::Bottom, Align::Start, 6.0)
        .instant_changes()
        .child(rows.w(width).padding(5.0))
}

fn suggestion(t: &Theme, name: &str, on: bool, help: Option<&str>, tint: Option<Tint>) -> El {
    let ink = if on { t.on_accent } else { t.text };
    let title = text(name.to_owned()).font(font(12.0, 600.0)).color(ink);
    let mut e = row()
        .role("option")
        .label(name)
        .w_full()
        .h(SUGGESTION_H)
        .px(8.0)
        .gap(12.0)
        .items_center()
        .radius(6.0);
    if let Some(tint) = tint {
        e = e.gap(8.0).child(
            el().size(10.0, 10.0)
                .radius(5.0)
                .fill(t.ink(tint))
                .border(1.0, if on { t.on_accent } else { t.text.alpha(0.14) }),
        );
    }
    if let Some(help) = help {
        e = e.child(title).child(
            text(help.to_owned())
                .font(font(12.0, 400.0))
                .color(if on { t.on_accent.alpha(0.8) } else { t.muted })
                .truncate()
                .align(Align::End)
                .grow(1.0),
        );
    } else {
        e = e.child(title.truncate().grow(1.0));
    }
    if on {
        e.fill(t.accent)
    } else {
        e.hover(t.hover)
    }
}

/// Function names, hints and SELECT options all follow the editor.
fn assist(app: &App, t: &Theme, kit: &Kit) -> Option<El> {
    let e = app.editing.as_ref()?;
    let place = e.place;
    if place == Place::Picker {
        return picker(app, t, kit);
    }
    let anchor = if place == Place::Cell {
        "editor"
    } else {
        Place::Bar.key()
    };
    let options = app.completions();
    if options.is_empty() {
        let f = app.signature()?;
        return Some(
            panel(t)
                .key("signature")
                .anchored(anchor, Side::Bottom, Align::Start, 6.0)
                .inert()
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .instant_changes()
                .child(text(f.name).font(font(12.0, 600.0)).color(t.text))
                .child(
                    text(format!("({})", f.args))
                        .font(font(12.0, 400.0))
                        .color(t.muted),
                ),
        );
    }
    let pick = e.pick.min(options.len() - 1);
    let rows = options.into_iter().enumerate().map(|(i, f)| {
        suggestion(t, f.name, i == pick, Some(f.help), None)
            .key(format!("fn-{}", f.name))
            .on_press(move |s: &mut App, tx: &mut Tx| s.complete(f, tx))
    });
    Some(
        suggestions(t, anchor, 340.0, col().children(rows))
            .key("completions")
            .label("Functions"),
    )
}

/// Only build rows near the viewport, even for a whole column of options.
fn picker(app: &App, t: &Theme, kit: &Kit) -> Option<El> {
    let e = app.editing.as_ref()?;
    let list = app.calc.choices(e.pos)?;
    let count = e.options.len();
    let width = list
        .items
        .iter()
        .take(50)
        .enumerate()
        .map(|(i, item)| {
            text_width(&item.label(), true) + if list.tint(i).is_some() { 70.0 } else { 52.0 }
        })
        .fold(app.sheet().width(e.pos.col), f32::max)
        .clamp(180.0, 340.0);
    let body = if count == 0 {
        let message = if list.items.is_empty() {
            "No options"
        } else {
            "No matches"
        };
        col().child(
            text(message)
                .h(SUGGESTION_H)
                .px(8.0)
                .align_y(Align::Center)
                .font(font(12.0, 400.0))
                .color(t.muted),
        )
    } else {
        let pos = e.pos;
        let items = list.items.clone();
        let selected = list.selected;
        let pick = e.pick;
        let options = e.options.clone();
        let keys = options.clone();
        let theme = *t;
        let rows = col()
            .key("select-rows")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                count,
                SUGGESTION_H,
                move |_: &App, i| format!("select-option-{}", keys[i]).into(),
                move |app: &App, i| {
                    let index = options[i];
                    let tint = app.calc.choices(pos).and_then(|list| list.tint(index));
                    let label = items[index].label();
                    let mut row = suggestion(&theme, &label, i == pick, None, tint)
                        .focus_selected(Some(index) == selected)
                        .on_press(move |s: &mut App, tx: &mut Tx| s.pick_choice(index, tx));
                    if text_width(&label, true) + (if tint.is_some() { 70.0 } else { 52.0 }) > width
                    {
                        row = row.help(label);
                    }
                    if Some(index) == selected {
                        row = row.child(icon(&icons::CHECK, 16.0).color(if i == pick {
                            theme.on_accent
                        } else {
                            theme.accent
                        }));
                    }
                    row
                },
            )
            .reveal_selected(true)
            .virtual_selected_row(e.active_option().as_deref());
        col().child(
            col()
                .key("select-list")
                .w_full()
                .h(count.min(7) as f32 * SUGGESTION_H)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rows)
                .scroll_bar(kit),
        )
    };
    Some(
        suggestions(t, "editor", width, body)
            .key("choices")
            .preserve_focus_on_press(true)
            .label(format!("Options for {}", e.pos)),
    )
}

/// A warning in a location's heading explains itself without pushing the tables down.
#[cfg(not(target_arch = "wasm32"))]
fn sync_panel(app: &App, t: &Theme, i: usize) -> El {
    let place = &app.link.places[i];
    let tables = app.docs.iter().filter_map(|d| place.files.get(&d.id));
    let count = tables
        .clone()
        .filter(|name| place.synced.contains_key(*name))
        .count();
    let added = tables.count() > count;
    let (copies, restore) = if count == 1 {
        ("the local copy", "Restore Table")
    } else {
        ("the local copies", "Restore Tables")
    };
    let detail = match &place.trouble {
        Some(why) if i == crate::sync::LOCAL => format!("{why}. Sync and agent access are paused."),
        Some(why) => format!("{why}. Tables will try again automatically."),
        None if added => format!(
            "The folder in {} is empty. New tables will sync either way. Deleted tables can be recovered for 30 days.",
            app.link.title(i)
        ),
        None => format!(
            "The folder in {} is empty. If you keep it empty, {copies} will move to Recently Deleted for 30 days.",
            app.link.title(i)
        ),
    };
    let mut content = col()
        .w(294.0)
        .padding(14.0)
        .gap(8.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(icon(&icons::WARNING, 17.0).color(t.warning))
                .child(text("Sync paused").font(font(13.0, 600.0)).color(t.text)),
        )
        .child(text(detail).font(font(12.0, 400.0)).color(t.muted).wrap());
    if place.empty && place.trouble.is_none() {
        let choice = |label: &str, restore| {
            button(t, &format!("resolve-{i}-{restore}"), label)
                .grow(1.0)
                .fill(if restore { t.accent } else { t.field })
                .child(
                    text(label.to_string())
                        .font(font(12.0, 500.0))
                        .color(if restore { t.on_accent } else { t.text }),
                )
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    s.popover = None;
                    s.resolve_empty(i, restore, tx);
                })
        };
        content = content.child(
            row()
                .w_full()
                .mt(4.0)
                .gap(8.0)
                .child(choice(
                    if added { "Keep Deleted" } else { "Keep Empty" },
                    false,
                ))
                .child(choice(restore, true)),
        );
    }
    panel(t)
        .key("sync-panel")
        .role("dialog")
        .label("Sync paused")
        .anchored(format!("warning-{i}"), Side::Right, Align::Center, 6.0)
        .on_escape(|s: &mut App, _| s.popover = None)
        .child(content)
}

/// The apps that can be given Tables' tools, each with a button to do it.
#[cfg(unix)]
fn agents(app: &App, t: &Theme, hair: f32, cx: &Cx<App>) -> El {
    let line = |s: String, color: Color| text(s).font(font(12.0, 400.0)).color(color).wrap();
    let mut list = col()
        .w(320.0)
        .padding(14.0)
        .gap(12.0)
        .child(
            col()
                .gap(3.0)
                .child(
                    text("Work on tables with AI")
                        .font(font(13.0, 600.0))
                        .color(t.text),
                )
                .child(line(
                    "Connected apps can create, read, edit, delete, and recover tables in visible locations. Deleted tables are kept for 30 days.".into(),
                    t.muted,
                )),
        )
        .child(el().w_full().h(hair).fill(t.edge));
    if app.connect.agents.is_empty() {
        list = list.child(line(
            "Install Claude or ChatGPT in Applications, then open this panel again.".into(),
            t.muted,
        ));
    }
    for agent in &app.connect.agents {
        let (kind, name) = (agent.kind, agent.kind.name());
        let on = agent.is_connected();
        let (status, ink) = match &agent.state {
            Err(why) => (why.clone(), t.danger),
            Ok(_) if app.connect.needs_restart(kind) => {
                cx.wake_at_unix(cx.unix_ms() + 1_000);
                (format!("Restart {name} to finish"), t.text)
            }
            Ok(true) => ("Connected".into(), t.accent),
            Ok(false) => (kind.about().into(), t.muted),
        };
        let face = el().size(32.0, 32.0);
        let face = match &agent.icon {
            Some(image) => face.pixels(image.pixels()),
            None => face,
        };
        let verb = if on { "Disconnect" } else { "Connect" };
        let act = el()
            .key(format!("connect-{name}"))
            .role("button")
            .label(format!("{verb} {name}"))
            .focusable(true)
            .h(26.0)
            .px(11.0)
            .center()
            .radius(13.0)
            .fill(if on { t.field } else { t.accent })
            .press_scale(0.96)
            .child(
                text(verb)
                    .font(font(12.0, 500.0))
                    .color(if on { t.text } else { t.on_accent }),
            )
            .on_press(move |s: &mut App| s.connect.set(kind, !on));
        list = list.child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(face)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(name).font(font(13.0, 500.0)).color(t.text))
                        .child(line(status, ink)),
                )
                .child(act),
        );
    }
    let panel = panel(t)
        .key("agents-panel")
        .role("dialog")
        .label("Connect to AI")
        .on_escape(|s: &mut App, _| s.popover = None)
        .child(list);
    if app.sidebar && !app.connect.agents.is_empty() {
        panel.above("agents", 6.0)
    } else {
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .child(panel)
    }
}

/// The colour the open palette is changing.
fn chosen(app: &App, p: Popover) -> Option<Tint> {
    match p {
        Popover::FormulaColor { tint, .. } | Popover::Conditional { tint, .. } => Some(tint),
        Popover::Fill => app.style().fill,
        _ => app.style().color,
    }
}

fn palette(app: &App, t: &Theme, p: Popover) -> El {
    let panel = panel(t)
        .key("palette")
        .child(swatches(app, t, p).padding(12.0));
    if let Popover::FormulaColor { anchor, .. } = p {
        return panel
            .role("dialog")
            .label("Formula Color")
            .anchored_rect(anchor, Side::Bottom, Align::Center, 6.0)
            .modal_tx(true, colors::dismiss);
    }
    let fill = p == Popover::Fill;
    panel
        .label(if fill { "Fill Color" } else { "Text Color" })
        .anchored(
            if fill { "fill-color" } else { "text-color" },
            Side::Bottom,
            Align::Center,
            8.0,
        )
        .on_escape(|s: &mut App, _| s.popover = None)
}

fn swatches(app: &App, t: &Theme, p: Popover) -> El {
    let fill = p != Popover::TextColor;
    let now = chosen(app, p);
    let dot = |tint: Option<Tint>| {
        let (name, face, ink) = match tint {
            None => {
                let name = if fill { "No Fill" } else { "Default" };
                (name.to_string(), t.bg, t.text)
            }
            Some(c) => (c.name(), if fill { t.fill(c) } else { t.bg }, t.ink(c)),
        };
        let mark = match (now == tint, fill) {
            (true, true) => icon(&icons::CHECK, 14.0).color(ink),
            (false, true) if tint.is_none() => icon(&icons::CLOSE, 14.0).color(t.faint),
            (_, true) => el(),
            (_, false) => text("A").font(font(14.0, 600.0)).color(ink),
        };
        let ring = if now == tint {
            t.accent
        } else {
            ink.alpha(0.18)
        };
        el().key(format!("tint-{name}"))
            .role("button")
            .label(name.clone())
            .help(name)
            .checked(now == tint)
            .focusable(true)
            .press_on_return()
            .focus_selected(now == tint)
            .size(28.0, 28.0)
            .center()
            .radius(14.0)
            .fill(face)
            .border(if now == tint { 2.0 } else { 1.0 }, ring)
            .press_scale(0.92)
            .child(mark)
            .on_press(move |s: &mut App, tx: &mut Tx| colors::pick(s, p, tint, tx))
    };
    let more = button(t, "more-colors", "More Colors")
        .press_on_return()
        .on_hover_change(|s: &mut App, over, _| s.more_colors |= over)
        .on_press(|s: &mut App, tx: &mut Tx| {
            s.more_colors = true;
            if tx.by_keys() {
                tx.focus("tint-White", true);
            }
        });
    let more = if app.more_colors {
        more.fill(t.hover)
    } else {
        more
    };
    let grid = col().gap(8.0).focus_group().tab_always(true);
    let dots = |colors: &[Tint]| {
        row()
            .gap(8.0)
            .children(colors.iter().map(|c| dot(Some(*c))))
    };
    // Formula and rule colours are required. The More button takes the spare spot.
    if matches!(
        p,
        Popover::FormulaColor { .. } | Popover::Conditional { .. }
    ) {
        let more = if let Some(tint) = now.filter(|c| c.fixed().is_some()) {
            more.fill(t.fill(tint))
                .label(format!("More Colors, {} selected", tint.name()))
                .focus_selected(true)
                .radius(14.0)
                .border(2.0, t.accent)
                .child(icon(&icons::MORE, 18.0).color(t.text_on(now)))
        } else {
            more.child(icon(&icons::MORE, 18.0).color(t.muted))
        };
        return grid
            .child(dots(&Tint::ALL[..5]))
            .child(dots(&Tint::ALL[5..]).child(more));
    }
    let first = row().gap(8.0).child(dot(None));
    grid.child(first.children(Tint::ALL[..4].iter().map(|c| dot(Some(*c)))))
        .child(dots(&Tint::ALL[4..]))
        .child(
            more.w_full()
                .h(26.0)
                .pl(8.0)
                .pr(5.0)
                .child(text("More").font(font(13.0, 400.0)).color(t.text).grow(1.0))
                .child(icon(&icons::CHEVRON, 14.0).color(t.muted)),
        )
}

/// Every Tailwind colour: a column for each hue, light to dark, named as the pointer moves.
fn tailwind(app: &App, t: &Theme, p: Popover) -> El {
    const SIZE: f32 = 16.0;
    let now = chosen(app, p);
    let square = |tint: Tint| {
        let on = now == Some(tint) || app.over_color == Some(tint);
        let e = el()
            .key(format!("tint-{}", tint.name()))
            .role("button")
            .label(tint.name())
            .focusable(true)
            .press_on_return()
            .focus_selected(now == Some(tint))
            .checked(now == Some(tint))
            .size(SIZE, SIZE)
            .fill(t.fill(tint))
            .on_hover_change(move |s: &mut App, over, _| {
                if over {
                    s.over_color = Some(tint);
                } else if s.over_color == Some(tint) {
                    s.over_color = None;
                }
            })
            .on_press(move |s: &mut App, tx: &mut Tx| colors::pick(s, p, Some(tint), tx));
        if on {
            e.border(2.0, t.text_on(Some(tint)))
        } else {
            e
        }
    };
    let shades: Vec<Tint> = Tint::shades().collect();
    let rows = shades
        .chunks(HUES.len())
        .map(|r| row().children(r.iter().map(|c| square(*c))));
    let named = app.over_color.or(now.filter(|c| c.fixed().is_some()));
    let name = named.map_or_else(|| "Tailwind Colors".into(), Tint::name);
    let plain = |tint| square(tint).radius(4.0).border(1.0, t.faint);
    panel(t)
        .key("tailwind")
        .label("Tailwind Colors")
        .focus_group()
        .tab_always(true)
        .anchored(
            "palette",
            if matches!(p, Popover::Conditional { .. }) {
                Side::Right
            } else {
                Side::Bottom
            },
            Align::Center,
            6.0,
        )
        .on_escape(colors::dismiss)
        .instant_changes()
        .child(
            col()
                .padding(12.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .h(SIZE)
                        .gap(6.0)
                        .items_center()
                        .child(
                            text(name)
                                .key("color-name")
                                .font(font(12.0, 500.0))
                                .color(if named.is_some() { t.text } else { t.muted })
                                .grow(1.0),
                        )
                        .child(plain(Tint::White))
                        .child(plain(Tint::Black)),
                )
                .child(col().children(rows)),
        )
}
