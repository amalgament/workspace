//! The built-in example app: a client intake board. It lists the person's
//! contacts and recent intake tasks, and a short form files a new intake as a
//! task. It reads and writes only through the bridge, so it shows exactly what
//! its viewer may see.

use workspace_query::{ListSort, QueryFilters, QueryKind, QuerySpec, RecordSource};

use crate::domain::models::{AppManifest, AppSource, CreateApp, NamedQuery};

const HTML: &str = r#"<main>
  <header>
    <h1>Client intake</h1>
    <p class="muted" id="as-of"></p>
  </header>
  <form id="intake">
    <label>Client name <input name="client" required maxlength="120"></label>
    <label>What they need <input name="need" maxlength="200"></label>
    <button type="submit">Add intake</button>
  </form>
  <section>
    <h2>Recent intakes</h2>
    <ul id="intakes"><li class="muted">Loading</li></ul>
  </section>
  <section>
    <h2>Clients</h2>
    <ul id="clients"><li class="muted">Loading</li></ul>
  </section>
</main>"#;

const CSS: &str = r#"body { font: 14px/1.5 system-ui, sans-serif; margin: 0; padding: 16px; color: #1f2328; }
h1 { font-size: 18px; margin: 0; }
h2 { font-size: 14px; margin: 16px 0 8px; }
.muted { color: #6e7781; }
form { display: grid; gap: 8px; max-width: 420px; margin-top: 12px; }
label { display: grid; gap: 4px; }
input { font: inherit; padding: 6px 8px; border: 1px solid #d0d7de; border-radius: 6px; }
button { font: inherit; padding: 6px 12px; border: 0; border-radius: 6px; background: #1f6feb; color: white; cursor: pointer; justify-self: start; }
ul { list-style: none; padding: 0; margin: 0; }
li { padding: 6px 0; border-bottom: 1px solid #eaeef2; }"#;

const JS: &str = r#"const intakes = document.getElementById('intakes');
const clients = document.getElementById('clients');
const asOf = document.getElementById('as-of');

function fill(list, items, empty) {
  list.replaceChildren();
  if (items.length === 0) {
    const li = document.createElement('li');
    li.className = 'muted';
    li.textContent = empty;
    list.append(li);
    return;
  }
  for (const text of items) {
    const li = document.createElement('li');
    li.textContent = text;
    list.append(li);
  }
}

async function load() {
  const result = await workspace.runQuery('recentIntakes');
  const rows = result.value.kind === 'rows' ? result.value.rows : [];
  fill(intakes, rows.map((row) => row.record.title), 'No intakes yet');
  asOf.textContent = 'As of ' + new Date(result.asOf).toLocaleTimeString();
  const contacts = await workspace.listContacts({ limit: 20 });
  fill(clients, contacts.map((contact) => contact.name), 'No clients yet');
}

document.getElementById('intake').addEventListener('submit', async (event) => {
  event.preventDefault();
  const form = new FormData(event.target);
  const client = String(form.get('client')).trim();
  const need = String(form.get('need')).trim();
  if (!client) return;
  await workspace.createTask({ title: need ? 'Intake: ' + client + ', ' + need : 'Intake: ' + client });
  workspace.toast('Intake added');
  event.target.reset();
  await load();
});

load().catch((error) => workspace.toast(error.message, { kind: 'error' }));"#;

/// The example app, ready to create.
pub fn intake_board() -> CreateApp {
    CreateApp {
        name: "Client intake".to_owned(),
        source: AppSource {
            html: HTML.to_owned(),
            css: CSS.to_owned(),
            js: JS.to_owned(),
        },
        queries: vec![NamedQuery {
            name: "recentIntakes".to_owned(),
            query: QuerySpec {
                source: RecordSource::Tasks,
                filters: QueryFilters {
                    created_within_days: Some(30),
                    ..QueryFilters::default()
                },
                query: QueryKind::List {
                    limit: 20,
                    sort: ListSort::RecentlyCreated,
                },
            },
        }],
        // Its recent intakes are tasks, its clients are contacts, and its
        // form files a task.
        manifest: AppManifest {
            tasks: true,
            contacts: true,
            create_tasks: true,
            ..AppManifest::default()
        },
        sharing: None,
        note: Some("Created from the client intake example".to_owned()),
    }
}
