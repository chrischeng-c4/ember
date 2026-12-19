use weave::{PageRequest, View, view};

pub async fn page(_request: PageRequest) -> View {
    view! {
        <main class="fallback-page">
            <h1>"404 — Not Found"</h1>
            <p>"The page you requested does not exist in Ember Hub."</p>
            <p><a href="/">"Return to Ember Hub"</a></p>
        </main>
    }
}
