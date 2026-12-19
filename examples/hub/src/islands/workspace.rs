use weave::{View, island};

#[island]
pub fn Workspace(app_name: String) -> View {
    ember_ui::workspace_view(app_name)
}
