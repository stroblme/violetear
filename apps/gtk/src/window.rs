//! The window shell: a sidebar column and a tab column, each with a header bar of its own.

use crate::{actions, sidebar};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::cell::Cell;
use std::rc::Rc;

/// Sidebar collapse width in sp: the default sidebar beside a 480 px column. Larger interface
/// fonts collapse sooner because the sidebar's rows grow.
const COLLAPSE: f64 = 760.0;
const SIDEBAR_WIDTH: i32 = 280;

pub fn build(gtk_app: &adw::Application) {
    // Split headers, as GNOME Files has them: the sidebar is a full-height column with a header
    // of its own, and the tab bar belongs to the main column. The two headers share the window
    // controls, so they still read as one titlebar.
    let (switcher, panes) = sidebar::build();
    let sidebar_header = adw::HeaderBar::new();
    sidebar_header.set_show_end_title_buttons(false);
    sidebar_header.set_title_widget(Some(&switcher));
    let sidebar_column = adw::ToolbarView::builder()
        .width_request(200)
        .content(&panes)
        .build();
    sidebar_column.add_top_bar(&sidebar_header);

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&adw::WindowTitle::new("Colibri", "")));
    // In the header that never goes away, so a hidden sidebar comes back without the keyboard.
    let toggle = gtk::ToggleButton::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text(actions::label_of("win.sidebar"))
        .valign(gtk::Align::Center)
        .active(true)
        .build();
    toggle
        .bind_property("active", &sidebar_column, "visible")
        .bidirectional()
        .sync_create()
        .build();
    // The start window controls sit in the sidebar header, so the main header takes them over
    // while the sidebar is hidden.
    sidebar_column
        .bind_property("visible", &header, "show-start-title-buttons")
        .invert_boolean()
        .sync_create()
        .build();
    header.pack_start(&toggle);
    header.pack_end(&actions::menu_button());
    // The two headers end at the same height, whatever the text size makes of the window title.
    // The widgets keep the group alive.
    let headers = gtk::SizeGroup::new(gtk::SizeGroupMode::Vertical);
    headers.add_widget(&sidebar_header);
    headers.add_widget(&header);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&tabs()));
    // One flat background across the sidebar, the chrome and the photos.
    sidebar_column.add_css_class("colibri-flat");
    toolbar.add_css_class("colibri-flat");

    // ponytail: a plain `GtkPaned`, so the sidebar can be dragged, which `AdwOverlaySplitView`
    // cannot do. A narrow window hides the sidebar through a breakpoint of ours instead.
    let split = gtk::Paned::builder()
        .start_child(&sidebar_column)
        .end_child(&toolbar)
        .resize_start_child(false)
        .shrink_start_child(false)
        .position(SIDEBAR_WIDTH)
        .build();
    // The handle is the paned's own pixel, so the paned is flat too.
    split.add_css_class("colibri-flat");

    let window = adw::ApplicationWindow::builder()
        .application(gtk_app)
        .title("Colibri")
        .default_width(1100)
        .default_height(760)
        .content(&split)
        .build();
    install_collapse(&window, &split, &sidebar_column);
    actions::install(&window, &toggle);
    window.present();
    tracing::debug!(t_ms = crate::ms(), "window presented");
    #[cfg(feature = "bench")]
    crate::bench::install_bench_hooks(&window);
}

/// The main column: one tab view under its bar, and a status page while no tab is open.
fn tabs() -> gtk::Stack {
    let view = adw::TabView::builder().vexpand(true).build();
    // Hidden while it holds a single tab.
    let bar = adw::TabBar::builder().view(&view).autohide(true).build();
    bar.add_css_class("inline");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&bar);
    column.append(&view);
    let empty = adw::StatusPage::builder()
        .icon_name("image-x-generic-symbolic")
        .title("No Folder Open")
        .description("Pick a folder in the sidebar to see its photos")
        .build();
    let content = gtk::Stack::new();
    content.add_named(&column, Some("tabs"));
    content.add_named(&empty, Some("empty"));
    content.set_visible_child_name("empty");
    view.connect_n_pages_notify(glib::clone!(
        #[weak]
        content,
        move |view| content.set_visible_child_name(match view.n_pages() {
            0 => "empty",
            _ => "tabs",
        })
    ));
    content
}

/// Hide the sidebar below [`COLLAPSE`], and bring it back as it was, at its dragged width, once
/// the window is wide again. `F9` still shows it in a narrow window.
fn install_collapse(
    window: &adw::ApplicationWindow,
    split: &gtk::Paned,
    sidebar: &adw::ToolbarView,
) {
    let condition = adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        COLLAPSE,
        adw::LengthUnit::Sp,
    );
    let breakpoint = adw::Breakpoint::new(condition);
    // libadwaita lays the window out at its new width, sidebar and all, before it applies a
    // breakpoint. So the width kept is the last one the divider had short of the far edge, where
    // a clamp leaves it.
    let dragged = Rc::new(Cell::new(split.position()));
    split.connect_position_notify(glib::clone!(
        #[strong]
        dragged,
        move |split| {
            if split.position() < split.max_position() {
                dragged.set(split.position());
            }
        }
    ));
    // Whether the sidebar was up before the window went narrow, `None` while it is wide.
    let before = Rc::new(Cell::new(None));
    breakpoint.connect_apply(glib::clone!(
        #[weak]
        sidebar,
        #[strong]
        before,
        move |_| {
            before.set(Some(sidebar.is_visible()));
            sidebar.set_visible(false);
        }
    ));
    breakpoint.connect_unapply(glib::clone!(
        #[weak]
        split,
        #[weak]
        sidebar,
        move |_| {
            let Some(shown) = before.take() else {
                return;
            };
            // Unless F9 has it up, when the width may be one the reader dragged since.
            if !sidebar.is_visible() {
                split.set_position(dragged.get());
            }
            sidebar.set_visible(shown);
        }
    ));
    window.add_breakpoint(breakpoint);
}

/// The chrome's own CSS, once for the display.
///
/// `.colibri-flat` puts the sidebar, the headers and the main column on the view's background,
/// where the window's would band against it. A divider under the pointer takes the accent colour
/// without changing size, so it says it can be dragged before it is. `box-shadow: none` is what
/// makes that visible at all, as Adwaita draws the line as an inset shadow covering the handle.
pub fn install_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(
        ".colibri-flat, .colibri-flat:backdrop, \
           .colibri-flat > revealer > box, .colibri-flat > revealer > box:backdrop { \
           background-color: var(--view-bg-color); } \
         .colibri-flat > revealer > box { box-shadow: none; } \
         paned > separator:hover { box-shadow: none; background-color: var(--accent-bg-color); }",
    );
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
