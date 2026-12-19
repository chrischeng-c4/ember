use weave::{PageRequest, View, view};

use crate::islands::workspace::{Workspace, WorkspaceProps};

pub async fn page(_request: PageRequest) -> View {
    view! {
        <Workspace app_name="Ember Hub".to_owned()/>
    }
}
