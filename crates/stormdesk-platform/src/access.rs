//! Screen readers: a window's accessible items as an accessibility tree, published on the AT-SPI
//! bus through accesskit (Rust, over zbus), and the actions a screen reader asks for applied back
//! to the items.
//!
//! The tree is built from what Slint's items say about themselves (their accessible role and
//! properties) and rebuilt in full after each frame and each focus change while a screen reader
//! listens.

use std::collections::{HashMap, HashSet};

use accesskit::{
    Action, ActionData, ActionRequest, Live, Node, NodeId, Orientation, Rect, Role, Toggled,
    TreeId, TreeInfo, TreeUpdate,
};
use i_slint_core::accessibility::{
    AccessibilityAction, AccessibleStringProperty as Prop, SupportedAccessibilityAction,
    accessible_descendents, nearest_accessible_item,
};
use i_slint_core::input::FocusReason;
use i_slint_core::item_tree::ItemWeak;
use i_slint_core::items::{AccessibleRole, ItemRc};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::window::WindowInner;

use crate::{Message, Proxy};

/// The window itself is the tree's root.
const ROOT: NodeId = NodeId(0);

/// What a screen reader asks of a window. accesskit calls from its own thread; the request goes
/// to the event loop, which owns the window.
#[derive(Debug)]
pub(crate) enum Request {
    /// A screen reader started listening: send it the whole tree.
    Activate,
    /// Do something to an item.
    Action(ActionRequest),
    /// No screen reader listens any more.
    Deactivate,
}

/// accesskit's handlers for one window: each passes the request on to the event loop.
struct Handler {
    window: u64,
    proxy: Proxy,
}

impl Handler {
    fn send(&self, request: Request) {
        let _ = self.proxy.send(Message::Access(self.window, request));
    }
}

impl accesskit::ActivationHandler for Handler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        // The tree is built on the event loop's thread, which owns the items.
        self.send(Request::Activate);
        None
    }
}

impl accesskit::ActionHandler for Handler {
    fn do_action(&mut self, request: ActionRequest) {
        self.send(Request::Action(request));
    }
}

impl accesskit::DeactivationHandler for Handler {
    fn deactivate_accessibility(&mut self) {
        self.send(Request::Deactivate);
    }
}

/// A shown window's link to the AT-SPI bus.
pub(crate) struct Access {
    adapter: accesskit_unix::Adapter,
    pub(crate) nodes: Nodes,
    /// Whether a screen reader listens (it asked for the tree and has not gone away).
    pub(crate) active: bool,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl Access {
    pub(crate) fn new(window: u64, proxy: Proxy) -> Self {
        let handler = || Handler {
            window,
            proxy: proxy.clone(),
        };
        Self {
            adapter: accesskit_unix::Adapter::new(handler(), handler(), handler()),
            nodes: Nodes::default(),
            active: false,
        }
    }

    /// Send the whole tree of `window`, if a screen reader listens.
    pub(crate) fn update(&mut self, window: &slint::Window, title: &str, scale: f32) {
        if !self.active {
            return;
        }
        let tree = self.nodes.tree(window, title, scale);
        self.adapter.update_if_active(|| tree);
    }

    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.adapter.update_window_focus_state(focused);
    }
}

/// Stable node ids for a window's items, from one tree to the next.
#[derive(Default)]
pub(crate) struct Nodes {
    /// By item: its item tree's address and its index in it.
    ids: HashMap<(usize, u32), NodeId>,
    items: HashMap<NodeId, ItemWeak>,
    next: u64,
}

impl std::fmt::Debug for Nodes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nodes")
            .field("items", &self.items.len())
            .finish_non_exhaustive()
    }
}

fn key(item: &ItemRc) -> (usize, u32) {
    let tree: *const _ = &**item.item_tree();
    (tree.cast::<u8>() as usize, item.index())
}

impl Nodes {
    fn id(&mut self, item: &ItemRc) -> NodeId {
        let key = key(item);
        if let Some(id) = self.ids.get(&key) {
            return *id;
        }
        self.next += 1;
        let id = NodeId(self.next);
        self.ids.insert(key, id);
        self.items.insert(id, item.downgrade());
        id
    }

    /// Forget the items that are not in the tree any more.
    fn keep(&mut self, seen: &HashSet<NodeId>) {
        self.ids.retain(|_, id| seen.contains(id));
        self.items.retain(|id, _| seen.contains(id));
    }

    pub(crate) fn item(&self, id: NodeId) -> Option<ItemRc> {
        self.items.get(&id).and_then(ItemWeak::upgrade)
    }

    /// The whole tree of `window`, with `title` on its root and bounds in physical pixels at
    /// `scale`.
    pub(crate) fn tree(&mut self, window: &slint::Window, title: &str, scale: f32) -> TreeUpdate {
        let inner = WindowInner::from_pub(window);
        let mut nodes = Vec::new();
        let mut seen = HashSet::new();
        let mut root = Node::new(Role::Window);
        if !title.is_empty() {
            root.set_label(title);
        }
        if let Some(item) = inner.window_item_rc() {
            root.set_children(self.children(&item, scale, &mut nodes, &mut seen));
        }
        nodes.push((ROOT, root));
        self.keep(&seen);
        let focus = inner
            .focus_item
            .borrow()
            .upgrade()
            // Focus often sits on an item inside a widget; the widget is what the tree shows.
            .map(|item| self.id(&nearest_accessible_item(item)))
            .filter(|id| seen.contains(id))
            .unwrap_or(ROOT);
        TreeUpdate {
            nodes,
            tree: Some(TreeInfo {
                toolkit_name: Some("stormdesk".into()),
                ..TreeInfo::new(ROOT)
            }),
            tree_id: TreeId::ROOT,
            focus,
        }
    }

    fn children(
        &mut self,
        item: &ItemRc,
        scale: f32,
        nodes: &mut Vec<(NodeId, Node)>,
        seen: &mut HashSet<NodeId>,
    ) -> Vec<NodeId> {
        let mut ids = Vec::new();
        for child in accessible_descendents(item) {
            if !child.is_visible() {
                continue;
            }
            let id = self.id(&child);
            if !seen.insert(id) {
                continue;
            }
            let mut node = node(&child, scale);
            node.set_children(self.children(&child, scale, nodes, seen));
            nodes.push((id, node));
            ids.push(id);
        }
        ids
    }
}

/// An item's role as accesskit names it.
fn role(role: AccessibleRole) -> Role {
    use AccessibleRole as R;
    match role {
        R::Button => Role::Button,
        R::Checkbox => Role::CheckBox,
        R::Combobox => Role::ComboBox,
        R::Groupbox => Role::Group,
        R::Image => Role::Image,
        R::List => Role::ListBox,
        R::Slider => Role::Slider,
        R::Spinbox => Role::SpinButton,
        R::Tab => Role::Tab,
        R::TabList => Role::TabList,
        R::TabPanel => Role::TabPanel,
        R::Text => Role::Label,
        R::Table => Role::Table,
        R::Tree => Role::Tree,
        R::ProgressIndicator => Role::ProgressIndicator,
        R::TextInput => Role::TextInput,
        R::Switch => Role::Switch,
        R::ListItem => Role::ListBoxOption,
        R::RadioButton => Role::RadioButton,
        R::RadioGroup => Role::RadioGroup,
        R::WindowTitleBar => Role::TitleBar,
        R::Banner => Role::Banner,
        R::Complementary => Role::Complementary,
        R::ContentInfo => Role::ContentInfo,
        R::Form => Role::Form,
        R::Main => Role::Main,
        R::Navigation => Role::Navigation,
        R::Region => Role::Region,
        R::Search => Role::Search,
        _ => Role::GenericContainer,
    }
}

/// Roles whose value is a number.
fn numeric(role: Role) -> bool {
    matches!(
        role,
        Role::Slider | Role::SpinButton | Role::ProgressIndicator
    )
}

/// Roles a screen reader can move keyboard focus to.
fn focusable(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::CheckBox
            | Role::ComboBox
            | Role::Slider
            | Role::SpinButton
            | Role::Tab
            | Role::TextInput
            | Role::Switch
            | Role::ListBoxOption
            | Role::RadioButton
    )
}

/// One item's node, without its children.
fn node(item: &ItemRc, scale: f32) -> Node {
    let role = role(item.accessible_role());
    let mut node = Node::new(role);
    let text = |p: Prop| item.accessible_string_property(p).filter(|s| !s.is_empty());
    let flag = |p: Prop| text(p).is_some_and(|s| s == "true");
    let number = |p: Prop| text(p).and_then(|s| s.parse::<f64>().ok());

    if let Some(label) = text(Prop::Label) {
        node.set_label(label.as_str());
    }
    if let Some(description) = text(Prop::Description) {
        node.set_description(description.as_str());
    }
    if let Some(placeholder) = text(Prop::PlaceholderText) {
        node.set_placeholder(placeholder.as_str());
    }
    if numeric(role) {
        if let Some(v) = number(Prop::Value) {
            node.set_numeric_value(v);
        }
        if let Some(v) = number(Prop::ValueMinimum) {
            node.set_min_numeric_value(v);
        }
        if let Some(v) = number(Prop::ValueMaximum) {
            node.set_max_numeric_value(v);
        }
        if let Some(v) = number(Prop::ValueStep) {
            node.set_numeric_value_step(v);
        }
    } else if let Some(value) = text(Prop::Value) {
        node.set_value(value.as_str());
    }
    if flag(Prop::Checkable) {
        node.set_toggled(if flag(Prop::Checked) {
            Toggled::True
        } else {
            Toggled::False
        });
    }
    if text(Prop::Enabled).is_some_and(|s| s == "false") {
        node.set_disabled();
    }
    if flag(Prop::ReadOnly) {
        node.set_read_only();
    }
    if flag(Prop::Expandable) {
        node.set_expanded(flag(Prop::Expanded));
    }
    if flag(Prop::ItemSelectable) {
        node.set_selected(flag(Prop::ItemSelected));
    }
    if let Some(index) = text(Prop::ItemIndex).and_then(|s| s.parse::<usize>().ok()) {
        node.set_position_in_set(index + 1);
    }
    if let Some(count) = text(Prop::ItemCount).and_then(|s| s.parse::<usize>().ok()) {
        node.set_size_of_set(count);
    }
    match text(Prop::Orientation).as_deref() {
        Some("horizontal") => node.set_orientation(Orientation::Horizontal),
        Some("vertical") => node.set_orientation(Orientation::Vertical),
        _ => {}
    }
    match text(Prop::LiveRegion).as_deref() {
        Some("polite") => node.set_live(Live::Polite),
        Some("assertive") => node.set_live(Live::Assertive),
        _ => {}
    }

    let geometry = item.geometry();
    let origin = item.map_to_window(LogicalPoint::new(geometry.origin.x, geometry.origin.y));
    let scale = f64::from(scale);
    let (x, y) = (f64::from(origin.x) * scale, f64::from(origin.y) * scale);
    node.set_bounds(Rect {
        x0: x,
        y0: y,
        x1: x + f64::from(geometry.size.width) * scale,
        y1: y + f64::from(geometry.size.height) * scale,
    });

    let supported = item.supported_accessibility_actions();
    for (flag, action) in [
        (SupportedAccessibilityAction::Default, Action::Click),
        (SupportedAccessibilityAction::Increment, Action::Increment),
        (SupportedAccessibilityAction::Decrement, Action::Decrement),
        (SupportedAccessibilityAction::Expand, Action::Expand),
        (SupportedAccessibilityAction::SetValue, Action::SetValue),
        (
            SupportedAccessibilityAction::ReplaceSelectedText,
            Action::ReplaceSelectedText,
        ),
    ] {
        if supported.contains(flag) {
            node.add_action(action);
        }
    }
    if focusable(role) {
        node.add_action(Action::Focus);
    }
    node
}

/// Apply what a screen reader asked for to the item it named. Returns whether there was an item
/// to apply it to.
pub(crate) fn act(window: &slint::Window, item: &ItemRc, request: &ActionRequest) -> bool {
    let action = match (&request.action, &request.data) {
        (Action::Focus, _) => {
            WindowInner::from_pub(window).set_focus_item(item, true, FocusReason::Programmatic);
            return true;
        }
        (Action::Click, _) => AccessibilityAction::Default,
        (Action::Increment, _) => AccessibilityAction::Increment,
        (Action::Decrement, _) => AccessibilityAction::Decrement,
        (Action::Expand, _) => AccessibilityAction::Expand,
        (Action::SetValue, Some(ActionData::Value(v))) => {
            AccessibilityAction::SetValue((&**v).into())
        }
        (Action::SetValue, Some(ActionData::NumericValue(n))) => {
            AccessibilityAction::SetValue(n.to_string().into())
        }
        (Action::ReplaceSelectedText, Some(ActionData::Value(v))) => {
            AccessibilityAction::ReplaceSelectedText((&**v).into())
        }
        _ => return false,
    };
    item.accessible_action(&action);
    true
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::rc::Rc;

    use slint::ComponentHandle;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};

    use super::*;

    slint::slint! {
        #[edition = "1.19"]
        import { Button, CheckBox, Slider } from "std-widgets.slint";
        export component AccessTest inherits Window {
            width: 300px;
            height: 300px;
            in-out property <int> pressed;
            VerticalLayout {
                apply := Button {
                    text: "Apply";
                    clicked => { root.pressed += 1; }
                }
                CheckBox { text: "Dark"; }
                Slider { minimum: 0; maximum: 10; value: 3; }
                Text { text: "Gone"; visible: false; }
            }
        }
    }

    /// Slint needs a platform on the thread; the tree does not need Wayland.
    struct TestPlatform(Rc<MinimalSoftwareWindow>);

    impl Platform for TestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    fn component() -> AccessTest {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TestPlatform(window))).unwrap();
        let c = AccessTest::new().unwrap();
        c.show().unwrap();
        c
    }

    fn find<'a>(tree: &'a TreeUpdate, role: Role, label: &str) -> Option<&'a (NodeId, Node)> {
        tree.nodes
            .iter()
            .find(|(_, n)| n.role() == role && n.label() == Some(label))
    }

    #[test]
    fn tree_names_the_items() {
        let c = component();
        let tree = Nodes::default().tree(c.window(), "Settings", 1.0);
        let root = tree
            .nodes
            .iter()
            .find(|(id, _)| *id == ROOT)
            .map(|(_, n)| n)
            .unwrap();
        assert_eq!(root.role(), Role::Window, "the root is the window");
        assert_eq!(root.label(), Some("Settings"), "with the window's title");
        assert_eq!(
            tree.tree.as_ref().map(|t| t.root),
            Some(ROOT),
            "rooted there"
        );

        let (_, button) = find(&tree, Role::Button, "Apply").expect("the button is in the tree");
        assert!(
            button.supports_action(Action::Click),
            "a button can be pressed"
        );
        assert!(button.supports_action(Action::Focus), "and focused");
        let bounds = button.bounds().expect("the button has bounds");
        assert!(bounds.x1 > bounds.x0 && bounds.y1 > bounds.y0, "{bounds:?}");

        let (_, check) = find(&tree, Role::CheckBox, "Dark").expect("the check box is there");
        assert_eq!(check.toggled(), Some(Toggled::False), "unchecked");

        let (_, slider) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Slider)
            .expect("the slider is there");
        assert_eq!(slider.numeric_value(), Some(3.0), "its value");
        assert_eq!(slider.min_numeric_value(), Some(0.0), "its minimum");
        assert_eq!(slider.max_numeric_value(), Some(10.0), "its maximum");

        assert!(
            !tree.nodes.iter().any(|(_, n)| n.label() == Some("Gone")),
            "hidden items are left out"
        );
        let ids: HashSet<NodeId> = tree.nodes.iter().map(|(id, _)| *id).collect();
        for (_, n) in &tree.nodes {
            for child in n.children() {
                assert!(ids.contains(child), "every child is in the update");
            }
        }
    }

    #[test]
    fn node_ids_are_stable() {
        let c = component();
        let mut nodes = Nodes::default();
        let first = nodes.tree(c.window(), "", 1.0);
        let second = nodes.tree(c.window(), "", 1.0);
        let a = find(&first, Role::Button, "Apply").map(|(id, _)| *id);
        let b = find(&second, Role::Button, "Apply").map(|(id, _)| *id);
        assert!(a.is_some(), "the button is in the tree");
        assert_eq!(a, b, "the same item keeps its id");
    }

    #[test]
    fn scale_gives_physical_bounds() {
        let c = component();
        let one = Nodes::default().tree(c.window(), "", 1.0);
        let two = Nodes::default().tree(c.window(), "", 2.0);
        let width = |t: &TreeUpdate| {
            find(t, Role::Button, "Apply")
                .and_then(|(_, n)| n.bounds())
                .map(|b| b.x1 - b.x0)
                .unwrap()
        };
        assert_eq!(
            width(&two),
            width(&one) * 2.0,
            "bounds are in physical pixels"
        );
    }

    #[test]
    fn actions_reach_the_items() {
        let c = component();
        let mut nodes = Nodes::default();
        let tree = nodes.tree(c.window(), "", 1.0);
        let (id, _) = find(&tree, Role::Button, "Apply").unwrap();
        let item = nodes.item(*id).expect("the node names a live item");
        let click = ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *id,
            data: None,
        };
        assert!(act(c.window(), &item, &click), "a click is applied");
        assert_eq!(c.get_pressed(), 1, "pressing the button ran its callback");

        let focus = ActionRequest {
            action: Action::Focus,
            ..click
        };
        assert!(act(c.window(), &item, &focus), "focus is applied");
        let tree = nodes.tree(c.window(), "", 1.0);
        assert_eq!(tree.focus, *id, "the tree's focus follows");

        let scroll = ActionRequest {
            action: Action::ScrollIntoView,
            target_tree: TreeId::ROOT,
            target_node: *id,
            data: None,
        };
        assert!(
            !act(c.window(), &item, &scroll),
            "an action the items lack is refused"
        );
    }
}
