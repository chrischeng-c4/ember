use weave::{View, view};

pub fn layout(page: View) -> View {
    view! {
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <link rel="manifest" href="/manifest.json"/>
                <link rel="icon" href="/icon.svg" type="image/svg+xml"/>
                <link rel="stylesheet" href="/app.css"/>
                <title>"Ember Hub"</title>
            </head>
            <body>
                {page}
                <script type="module" src="/firebase-bridge.js"></script>
            </body>
        </html>
    }
}
