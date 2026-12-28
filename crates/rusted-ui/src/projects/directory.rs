//! Project directory. Search and pagination use normal keyboard-accessible GET forms.
use super::*;

const FILTERS: [ProjectFilter; 7] = [
    ProjectFilter::All,
    ProjectFilter::Review,
    ProjectFilter::Ready,
    ProjectFilter::Active,
    ProjectFilter::Attention,
    ProjectFilter::Verified,
    ProjectFilter::Cancelled,
];

fn filter_option(filter: ProjectFilter) -> (&'static str, &'static str) {
    match filter {
        ProjectFilter::All => ("all", "All statuses"),
        ProjectFilter::Review => ("review", "Review needed"),
        ProjectFilter::Ready => ("ready", "Ready"),
        ProjectFilter::Active => ("active", "In progress"),
        ProjectFilter::Attention => ("attention", "Needs attention"),
        ProjectFilter::Verified => ("verified", "Verified"),
        ProjectFilter::Cancelled => ("cancelled", "Cancelled"),
    }
}

fn row(p: &ProjectSummary) -> AnyView {
    let (state, tone) = status(p.state);
    view! {
        <li>
            <a class="pr-entry" href=format!("/projects/{}",p.id)>
                {icon("projects")}
                <span class="pr-entry-name"><strong>{p.name.clone()}</strong>
                    <small>{short(&p.id)}</small>
                </span>
                <span class=format!("pr-status {tone}")>{state}</span>
                <span class="pr-entry-time">{details::event_time(p.updated_at)}</span>
                {icon("arrow")}
            </a>
        </li>
    }
    .into_any()
}

fn pager(d: &ProjectDirectory) -> Option<AnyView> {
    let pages = d.matches.div_ceil(limits::PROJECT_PAGE);
    (pages>1).then(|| {
        let page=d.page;
        let control=|number:usize,label:&'static str|view!{
            <button type="submit" class="pr-btn" name="page" value=number.to_string()>{label}</button>
        };
        let previous=(page>1).then(||control(page-1,"Previous"));
        let next=(page<pages).then(||control(page+1,"Next"));
        view!{
            <form class="pr-between pr-directory-pages" method="get" action="/projects" aria-label="Project pages">
                <input type="hidden" name="tab" value="all"/>
                <input type="hidden" name="search" value=d.search.clone()/>
                <input type="hidden" name="status" value=filter_option(d.status).0/>
                <span class="pr-help">{format!("Page {page} of {pages}")}</span>
                <div class="pr-actions">{previous}{next}</div>
            </form>
        }.into_any()
    })
}

pub(super) fn render(d: &ProjectDirectory) -> AnyView {
    let first = (d.page - 1) * limits::PROJECT_PAGE;
    let filtered = d.status != ProjectFilter::All || !d.search.is_empty();
    let result = if d.items.is_empty() {
        let (message, tip) = if !filtered {
            (
                "No projects yet",
                "Create a project to save a brief and start working.",
            )
        } else {
            (
                "No matching projects",
                "Try another status or search for part of a name or ID.",
            )
        };
        view! {
            <div class="pr-directory-empty">
                {icon("projects")}<h2>{message}</h2><p class="pr-help">{tip}</p>
                {(!filtered).then(||view!{<a class="pr-btn" href="/projects?tab=new">{icon("plus")}"Create project"</a>})}
            </div>
        }
        .into_any()
    } else {
        let label = if d.matches > limits::PROJECT_PAGE {
            format!(
                "{}–{} of {} projects",
                first + 1,
                first + d.items.len(),
                d.matches
            )
        } else {
            count(d.matches, "project")
        };
        let entries = d.items.iter().map(row).collect_view();
        view!{
            <section class="pr-directory" aria-label="Project results">
                <header class="pr-between"><h2>{label}</h2><small>"Latest activity first"</small></header>
                <ul role="list">{entries}</ul>
                {pager(d)}
            </section>
        }.into_any()
    };
    let clear =
        filtered.then(|| view! {<a class="pr-reset" href="/projects?tab=all">"Clear filters"</a>});
    let statuses=FILTERS.into_iter().map(|filter|{
        let (value,label)=filter_option(filter);
        let total=d.counts.get(&filter).copied().unwrap_or_default();
        view!{<option value=value selected=d.status==filter>{format!("{label} ({total})")}</option>}
    }).collect_view();
    view!{
        <div class="pr-between"><h1>"All projects"</h1>{clear}</div>
        <form class="pr-directory-search pr-library-search" role="search" method="get" action="/projects">
            <input type="hidden" name="tab" value="all"/>
            <label>
                {icon("search")}
                <input name="search" type="search" autocomplete="off" maxlength="100"
                    aria-label="Project name or ID" placeholder="Search by name or ID" value=d.search.clone()/>
            </label>
            <select aria-label="Project status" name="status">{statuses}</select>
            <button type="submit" class="pr-btn primary">"Search"</button>
        </form>
        {result}
    }.into_any()
}
