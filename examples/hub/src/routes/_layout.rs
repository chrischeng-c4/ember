use weave::{View, asset, view};
use weave_surface::{surface_scripts, surface_styles};

pub fn layout(page: View) -> View {
    view! {
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <link rel="manifest" href="/manifest.json"/>
                <link rel="icon" href="/icon.svg" type="image/svg+xml"/>
                {surface_styles("")}
                <link rel="stylesheet" href=asset("/css/theme.css")/>
                <link rel="stylesheet" href=asset("/css/base.css")/>
                <link rel="stylesheet" href=asset("/css/shell.css")/>
                <link rel="stylesheet" href=asset("/css/auth.css")/>
                <link rel="stylesheet" href=asset("/css/threads.css")/>
                <link rel="stylesheet" href=asset("/css/tasks.css")/>
                <link rel="stylesheet" href=asset("/css/agents.css")/>
                <link rel="stylesheet" href=asset("/css/memories.css")/>
                <link rel="stylesheet" href=asset("/css/widgets.css")/>
                <link rel="stylesheet" href=asset("/css/projects.css")/>
                <title>"Ember Hub"</title>
            </head>
            <body>
                {page}
                {surface_scripts("")}
                <script type="module" src="/firebase-bridge.js"></script>
            </body>
        </html>
    }
}
