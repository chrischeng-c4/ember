use weave::{View, view};

pub fn layout(page: View) -> View {
    view! {
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <link rel="manifest" href="/manifest.json"/>
                <link rel="icon" href="/icon.svg" type="image/svg+xml"/>
                <link rel="stylesheet" href="/css/base.css"/>
                <link rel="stylesheet" href="/css/shell.css"/>
                <link rel="stylesheet" href="/css/auth.css"/>
                <link rel="stylesheet" href="/css/threads.css"/>
                <link rel="stylesheet" href="/css/tasks.css"/>
                <link rel="stylesheet" href="/css/agents.css"/>
                <link rel="stylesheet" href="/css/memories.css"/>
                <link rel="stylesheet" href="/css/widgets.css"/>
                <title>"Ember Hub"</title>
            </head>
            <body>
                {page}
                <script type="module" src="/firebase-bridge.js"></script>
            </body>
        </html>
    }
}
