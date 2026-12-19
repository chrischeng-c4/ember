use weave::{PageRequest, View, view};

pub async fn page(_request: PageRequest) -> View {
    view! {
        <main class="fallback-page">
            <h1>"Something went wrong"</h1>
            <p>"Ember Hub encountered an internal error while rendering this page."</p>
            <p><a href="/">"Return to Ember Hub"</a></p>
        </main>
    }
}
