use super::*;

/// Startup-stage timestamps on stderr, behind `GITTEN_START_LOG=1`.
///
/// Time-to-first-frame hides between stages nobody measures: acquisition and
/// the config were timed, the GPUI window path never was, so a slow launch
/// could not be attributed to anything. Every mark prints cumulative
/// milliseconds since the top of [`main`] and the step since the previous
/// mark, which is what makes a jittery macOS launch readable — three runs of
/// one number mean nothing; three runs of a table do.
///
/// Off by default, and the off path is one relaxed load per mark across about
/// a dozen marks in a launch. The first mark also pins `T0`, so nothing before
/// it is miscounted.
pub(crate) mod start {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::OnceLock;
    use std::time::Instant;

    static T0: OnceLock<Instant> = OnceLock::new();
    static LAST_US: AtomicU64 = AtomicU64::new(0);

    pub fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("GITTEN_START_LOG").is_some_and(|v| v != "0"))
    }

    /// Pins the epoch. Later than process start by exec and dyld, which no
    /// user-space code here can move.
    pub fn begin(now: Instant) {
        _ = T0.set(now);
    }

    pub fn mark(stage: &str) {
        if !on() {
            return;
        }
        let now = Instant::now();
        let t0 = *T0.get_or_init(|| now);
        let us = now.duration_since(t0).as_micros() as u64;
        let prev = LAST_US.swap(us, Relaxed);
        eprintln!(
            "[start] {:>8.3}ms  (+{:>8.3}ms)  {stage}",
            us as f64 / 1e3,
            (us - prev) as f64 / 1e3,
        );
    }
}

/// The title strip, which is also the window's titlebar — see the note on
/// [`window_options`]. Fifty-three pixels per the workspace spec: traffic
/// lights, branch control, Commands and Push with clear vertical air. The
/// lights recenter from this constant, so the strip grows without a second
/// edit wherever they are placed.
pub(crate) const TITLE_H: f32 = 53.0;
/// Where the traffic lights start, and therefore how much room they need. macOS
/// draws three 12px buttons with ~8px between them, so they end around 62; the
/// repository begins after the 16px cluster gap.
pub(crate) const LIGHTS_X: f32 = 10.0;
pub(crate) const LIGHTS_W: f32 = 78.0;
/// The branch chip follows the title-bar controls' larger target height.
pub(crate) const CHIP_H: f32 = 28.0;
/// The workspace's shortest honest height: the inspector's floor — the
/// shortest the rail can be and still offer a commit — bracketed by the
/// title and status strips. The stacked panes this used to measure are
/// gone; the rail is what sets it now.
pub(crate) const WINDOW_MIN_H: f32 = views::inspector::MIN_H + TITLE_H + chrome::STATUS_H;

/// What only this client has. The two views, the arguments and `gitten.toml` are
/// documented once, in `gitten_app::cli::usage`, because they are the same in
/// every client — see that function for why that is a promise and not a
/// convenience.
pub(crate) const EXTRA: &str = "  `,` opens the settings: the presentation (unified, side-by-side),
  where a line too wide for the window breaks (off, word, char), the diff
  algorithm (histogram, patience, myers), how much whitespace has to match
  (exact, trailing, change, all — git's default, --ignore-space-at-eol, -b and
  -w), the theme (the gitten set, the guide-v2 set, and whatever gitten.toml
  adds), and the rest of the live knobs. Changes apply now and save to
  gitten.toml. `s` cycles the presentation, `w` the wrap and `T` the theme —
  all three through `[keys]` in gitten.toml, where `?` lists everything.

  The repository title is itself a control: clicking it (or `o`) opens the
  recent repositories to switch between in place, and `O` takes a path
  instead; `Browse…` below the list opens the system file picker.
  Switching re-reads every pane; the recent file lives beside the
  session, not in gitten.toml.

  The file is re-read every time it is saved, and colours and font apply on the
  next frame — no rebuild, no relaunch.

  ./dev.sh <args>  rebuild and relaunch on every source change, landing back
                   on the row you were reading. Debug build and the overlay by
                   default; pass --release before trusting a timing.

  GITTEN_STATS=1   frame, row and heap overlay
";

pub(crate) fn run() {
    start::begin(std::time::Instant::now());
    start::mark("main enter");
    // Arguments, `gitten.toml`, `--help`, `gitten config` — all of it shared
    // with every other client — see `gitten_app`. The acquisition is the one
    // stage a window does not wait for: it is scheduled after the window is
    // up, through the same wave a repository switch rides, and the road to
    // frame zero is configuration only. What is left in this file is a window.
    let mut startup = Startup::new("gitten", View::Commits)
        .blurb("a git client")
        .extra(EXTRA);
    let bare = bare_launch_view(startup.take());
    // Which door this launch takes, decided before anything runs: a
    // repository launch defers its acquisition past the window, and a
    // fixture or patch — acquired in-process, no spawn floor, no window to
    // buy time against — keeps the synchronous road and its stderr failures
    // exactly as they were.
    let repo_launch = matches!(
        gitten_app::cli::parse(startup.take(), View::Commits),
        Request::Open {
            source: Source::Repo { .. },
            ..
        }
    );
    // A bare launch from Finder or `open` arrives with no arguments and a
    // working directory of `/`: the shared parse opens the default view of
    // `.`, which is usually not a repository, and there is no terminal for
    // the failure to be printed to. Deciding costs one cheap `git status` on
    // the one path that needs it — a window-opened-anyway cannot learn it
    // before drawing. With no repository here, the latest recent one opens —
    // or, with no history at all, one is offered to pick. Anything explicit
    // keeps the window-first path and its in-window answer to a repository
    // that will not open.
    // A verify run never takes the bare road: there is no person to offer a
    // picker to, and a recent repository is not the one the steps were
    // written against. It goes through the ordinary parse and fails there.
    if let Some(view) = bare.filter(|_| !verifying()) {
        if gitten_git::open(std::path::Path::new("."))
            .status()
            .is_err()
        {
            let recents = gitten_app::projects::load();
            if let Some(started) = open_recent(view, &recents) {
                let app = gpui_platform::application().with_assets(assets::Assets::default());
                start::mark("gpui application up; entering run");
                app.run(move |cx| open_main_window(Launch::Ready(started), cx));
                return;
            }
            eprintln!("gitten: no repository here; choose one to open");
            let app = gpui_platform::application().with_assets(assets::Assets::default());
            app.run(move |cx| offer_repo_then_open(view, cx));
            return;
        }
    }
    let launch = if repo_launch {
        startup.configure().map(Launch::Skeleton)
    } else {
        startup.go().map(Launch::Ready)
    };
    match launch {
        Ok(launch) => {
            #[cfg(feature = "verify")]
            if verify::requested() {
                verify::run(launch);
            }
            let app = gpui_platform::application().with_assets(assets::Assets::default());
            start::mark("gpui application up; entering run");
            app.run(move |cx| open_main_window(launch, cx));
        }
        Err(exit) => exit.finish(),
    }
}

/// What `main` opens once startup produced it: globals, the config watcher, the
/// menus and the window itself. One function so every entry — a repository
/// from the command line, the latest recent after a bare launch found none,
/// or one picked after that found none either — builds the same window
/// through the same path.
/// What `main` hands [`open_main_window`]: a launch that already holds its
/// rows, and one that will hold them shortly.
pub(crate) enum Launch {
    /// Startup acquired before the window opened — `loaded` is here, and the
    /// views build from it. Two launches keep the synchronous road: a
    /// fixture or a patch, whose acquisition is an in-process read with no
    /// spawn floor to defer, and a bare launch, whose acquisition is what
    /// *chose* the repository.
    Ready(Started),
    /// The window first. Screens register empty at the wave's source
    /// generation, the restore waits for the wave, and the acquisition runs
    /// through the same background wave a repository switch rides — nothing
    /// about it is new code; what is new is that startup rides it too.
    Skeleton(Configured),
}

/// A sidebar pane's header while the wave that fills it is still running —
/// the skeleton frame's one honest word. Never a count: nothing has been
/// counted yet. The wave's apply halves replace it with the real label.
pub(crate) const STARTUP_LOADING: &str = "loading";

pub(crate) fn open_main_window(launch: Launch, cx: &mut App) {
    start::mark(match &launch {
        Launch::Ready(_) => "startup done (args + gitten.toml + acquire)",
        Launch::Skeleton(_) => {
            "startup done (args + gitten.toml; acquisition deferred to the wave)"
        }
    });
    let (which, source, host, data, label, config_path, repo_open) = match launch {
        Launch::Ready(started) => {
            let Started {
                view: which,
                source,
                host,
                loaded,
                config: config_path,
                repo,
            } = started;
            let label = loaded.label.clone();
            (
                which,
                source,
                Rc::new(host),
                Some(loaded.data),
                label,
                config_path,
                repo,
            )
        }
        Launch::Skeleton(configured) => {
            let Configured {
                view: which,
                source,
                host,
                config: config_path,
                repo,
            } = configured;
            (
                which,
                source,
                Rc::new(host),
                None,
                STARTUP_LOADING.to_string(),
                config_path,
                repo,
            )
        }
    };
    // The generation the skeleton's wave targets: every screen registers one
    // below it, so the first wave — like every later one — fills exactly what
    // is stale. A Ready launch needs no wave; its screens register at the
    // generation they were acquired at.
    let wave_target = Generation::default().advance();
    let skeleton = data.is_none();

    // Names this exact view, so a saved scroll position is only ever restored
    // into the diff it was taken in — see `session.rs`.
    let session_key = source.key(which);
    let session_path = session::path();

    // How to fetch the diff again with a different algorithm, and where a
    // commit's diff would come from. Built here, where the source is known, so
    // nothing downstream has to learn what a repository is. `None` for a `.diff`
    // fixture. The handle is the one Startup opened, so every re-acquisition
    // keeps any backend state alive rather than opening the path again.
    let (rediff, repo) = match (&source, repo_open) {
        (Source::Repo { path, .. }, Some(repo)) => {
            let for_diff = repo.clone();
            let rediff: Rediff = Rc::new(move |host: &Host, over: &Overrides, revision: &str| {
                gitten_git::diff(for_diff.as_ref(), revision, &host.differ, over)
            });
            // Canonicalised once, here: `.` is what every launch is handed by
            // default and has no name to put in a title, and a syscall on the
            // render path is not the place to find one.
            let path = path.canonicalize().unwrap_or_else(|_| path.clone());
            // Every launch is a visit: the project menu reads this file, and
            // a repository opened any way at all belongs in it. Recorded from
            // the executor rather than inline — a read-plus-write of the
            // recents file is nothing the first frame waits for, and the
            // menu reads it only when it opens.
            let visit = path.clone();
            cx.spawn(async move |_| gitten_app::projects::record(&visit))
                .detach();
            (Some(rediff), Some((path, repo)))
        }
        _ => (None, None),
    };

    let which_name = which.name();

    // One for the action handler, one for the strip: both reload from the file,
    // and the async task below takes the original.
    let shell_config_path = config_path.clone();

    start::mark("app.run enter");
    gpui_component::init(cx);
    input::bind_keys(cx);
    cx.set_global(config::Active(host.clone()));
    // Nothing picked yet: the file's theme is the one on screen.
    cx.set_global(config::Chosen(None));
    // No settings window until one is asked for: the opener reads this to
    // activate instead of duplicating.
    cx.set_global(settings_window::Open::default());
    // After `gpui_component::init`, which sets its own theme to Light — see
    // `config::sync_widgets`, which is the only thing standing between that
    // and a pair of light scrollbars over a near-black diff.
    config::sync_widgets(&host, cx);
    start::mark("run setup through widget theme sync");

    // Re-read the file whenever it is written, and hand the result to every
    // window. The watcher's callback runs on its own thread, so it only sets
    // a flag; the task below is what touches the app.
    //
    // Polling a flag rather than plumbing an async channel through: a save is
    // a human action, 120 ms of latency is imperceptible, and this is five
    // lines with nothing to get wrong about wakeups.
    let dirty = Arc::new(AtomicBool::new(false));
    let watcher = {
        let dirty = dirty.clone();
        config::watch(&config_path, move || dirty.store(true, Ordering::Relaxed)).ok()
    };
    if watcher.is_none() {
        eprintln!(
            "gitten: could not watch {}; config reload is off",
            config_path.display()
        );
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        // Held for as long as the task lives: dropping a `notify` watcher
        // stops it watching, silently.
        let _watcher = watcher;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            if !dirty.swap(false, Ordering::Relaxed) {
                continue;
            }
            // The same call a theme pick makes — see `config::reload`.
            let warnings = cx.update(|cx| config::reload(&config_path, cx));
            for w in warnings {
                eprintln!("gitten: {w}");
            }
        }
    })
    .detach();

    // The platform's keys, not this app's: these exist for the menu and for
    // the two chords the keymap cannot spell — the platform modifier never
    // reaches `command::Key` — and their handlers are the element-level
    // adapters in `render`, which call the same named dispatch every
    // keypress uses. Nothing else is a `KeyBinding` anywhere in this crate:
    // `s`, `w`, `T`, `escape` and the rest resolve through the live keymap,
    // where `[keys]` can move them.
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-c", CopySelection, None),
        KeyBinding::new("cmd-a", SelectAll, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        // The palette and the commit key: cmd-k opens the command list from
        // anywhere, cmd-enter commits staged work from anywhere. Both are
        // adapters onto named commands — `commands.palette` and the
        // workspace's commit door — so a config file still owns every
        // binding this map could have spelled.
        KeyBinding::new("cmd-k", ShowCommands, None),
        KeyBinding::new("cmd-enter", CommitStaged, None),
        // The sidebar pair: cmd-b hides the left rail, cmd-alt-b the
        // destination's second rail — the inspector in Changes, the branch
        // timeline in History — so one chord always means "the rail beside
        // the diff I am reading".
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        KeyBinding::new("cmd-alt-b", ToggleSecondary, None),
    ]);

    // Open the window here and now, not from a spawned task: the task only
    // ran at the executor's next pump, which put a scheduling hop between
    // this body and the first frame for no benefit — and every registration
    // above is in place before any event can be delivered, because none are
    // delivered until this closure yields.
    start::mark("opening window");
    // Read once per launch and passed along, rather than read wherever it is
    // wanted: a door that is refused says so on stderr, and a parse run twice
    // says it twice — a doubled warning reads as a broken window, which is the
    // opposite of what these are for.
    let doors = qa::Doors::from_env();
    cx.open_window(
        window_options(started_title(which, &label).into(), doors.geom),
        move |window, cx| {
            start::mark("window callback enter");
            // Where the last run of this exact command left off. Restored
            // before the first frame so you never see row 0 flash past.
            let resume = session::restore(&session_key, &session_path);
            start::mark("session restored");
            // The remembered rule goes to every diff this launch builds —
            // the same way the rail widths go to the workspace below.
            let split = resume
                .as_ref()
                .and_then(|s| s.split)
                .unwrap_or(views::split::SPLIT_HALF);
            #[allow(clippy::type_complexity)]
            // The saved row is applied to the views above, and the periodic
            // task below reads the live row off the shell — so the
            // tuple's own handle is spare by construction.
            let (screen, rendered, _top, total, note, load): (
                Screen,
                Rc<Cell<usize>>,
                Rc<Cell<usize>>,
                Rc<Cell<usize>>,
                Rc<std::cell::RefCell<SharedString>>,
                String,
            ) = match data {
                Some(Data::Commits(commits)) => {
                    let e = cx.new(|_| views::commits::Commits::new(commits, host.clone()));
                    if let Some(r) = &resume {
                        // The viewport model is filled in before either
                        // call, so a saved row clamps against a list that
                        // exists and a margin from the live file — see
                        // `Commits::scroll_to`.
                        e.update(cx, |v, _| {
                            v.scroll_to(r.top, &host);
                            v.go_to(r.top, &host);
                        });
                    }
                    let v = e.read(cx);
                    (
                        Screen::commits(e, source.clone(), Generation::default(), label.clone()),
                        v.rendered.clone(),
                        // The commit graph has a fixed row count: one per
                        // commit, and nothing reflows it.
                        v.top.clone(),
                        Rc::new(Cell::new(v.total())),
                        Rc::new(std::cell::RefCell::new(SharedString::default())),
                        v.load.clone(),
                    )
                }
                Some(Data::Diff(files)) => {
                    let e = cx.new(|cx| views::diff::Diff::new(files, host.clone(), cx));
                    e.update(cx, |v, cx| v.set_divider(split, &host, cx));
                    let v = e.read(cx);
                    if let Some(r) = &resume {
                        v.scroll_to(r.top, &host);
                        v.go_to(r.top, &host);
                    }
                    (
                        Screen::diff(
                            e.clone(),
                            Some(source.clone()),
                            Generation::default(),
                            label.clone(),
                        ),
                        v.rendered.clone(),
                        v.top.clone(),
                        v.total.clone(),
                        v.note.clone(),
                        v.load.clone(),
                    )
                }
                // A launch never opens on a conflict: the files pane does
                // not exist at startup, so no eye could be on one. The arm
                // names itself rather than hiding in a wildcard, so a
                // future launch that can open on a conflict must say what
                // screen it means.
                Some(Data::Conflict(..)) => {
                    unreachable!("no launch opens on a conflict")
                }
                // The skeleton: the same screens at their loading shapes,
                // one generation below the wave that fills them. The saved
                // row waits — restoring into an empty list would clamp it
                // away — and rides `pending_restore`, which the wave's
                // `finish_refresh` applies before it schedules the preview.
                None => match which {
                    View::Commits => {
                        let e = cx.new(|_| views::commits::Commits::new(Vec::new(), host.clone()));
                        let v = e.read(cx);
                        (
                            Screen::commits(
                                e,
                                source.clone(),
                                Generation::default(),
                                STARTUP_LOADING,
                            ),
                            v.rendered.clone(),
                            // The commit graph has a fixed row count: one
                            // per commit, and nothing reflows it.
                            v.top.clone(),
                            Rc::new(Cell::new(0)),
                            Rc::new(std::cell::RefCell::new(SharedString::default())),
                            // The view's own load — the empty list measured
                            // honestly, "0 commits · 0 lanes" — and not a
                            // bare empty string: the overlay's second row
                            // renders whatever lands here, and an empty
                            // string is a row of nothing.
                            v.load.clone(),
                        )
                    }
                    View::Diff => {
                        let e = cx.new(|cx| views::diff::Diff::new(Vec::new(), host.clone(), cx));
                        e.update(cx, |v, cx| v.set_divider(split, &host, cx));
                        let v = e.read(cx);
                        (
                            Screen::diff(
                                e.clone(),
                                Some(source.clone()),
                                Generation::default(),
                                STARTUP_LOADING,
                            ),
                            v.rendered.clone(),
                            v.top.clone(),
                            v.total.clone(),
                            v.note.clone(),
                            v.load.clone(),
                        )
                    }
                },
            };
            let has_column = matches!(screen, Screen::Commits { .. });
            // The diff main view. A launch that opened on a *list* starts
            // it empty — its rows arrive with the first selection's
            // scheduled load, and the header names the commit from frame
            // one. A launch that opened on a diff (`gitten diff …`, a
            // fixture, a patch) *is* this screen: same rows, no commit
            // list.
            let main_screen = match &screen {
                Screen::Commits { .. } => {
                    let e = cx.new(|cx| views::diff::Diff::new(Vec::new(), host.clone(), cx));
                    e.update(cx, |v, cx| v.set_divider(split, &host, cx));
                    Screen::diff(e, None, Generation::default(), "")
                }
                other => other.clone(),
            };
            let mut initial_panes = panes::Panes::new(which_name, screen);

            // The working tree gets its compact pane, above wherever a
            // diff later opens. One blocking `git status` here, beside the
            // rest of startup acquisition; from the next write on, the
            // generation-guarded refresh path keeps it current. A fixture
            // has no repository and so no pane at all.
            if repo.is_some() {
                if skeleton {
                    // The skeleton's sidebars: registered at their loading
                    // shape, one generation below the wave — the wave's own
                    // `refresh` halves are what fill them, so no read here
                    // is a read the refresh path does not already run. The
                    // pane exists from frame one, which is the whole point:
                    // the number keys, the cycle and the walk derive from
                    // registration, not from data. An empty working tree
                    // would be a *claim*; the loading label on the header is
                    // the only sentence these rows are allowed to make.
                    initial_panes.register(
                        "files",
                        Screen::files(
                            cx.new(|_| {
                                views::files::Files::from_prepared(views::files::prepare(
                                    &Default::default(),
                                    "",
                                    // No side reads before the first refresh:
                                    // file-level boxes until the wave lands.
                                    std::collections::HashMap::new(),
                                ))
                            }),
                            Generation::default(),
                            STARTUP_LOADING,
                        ),
                    );
                    initial_panes.focus(0);
                    let branches = cx.new(|_| {
                        views::branches::Branches::from_prepared(views::branches::prepare(
                            Vec::new(),
                            Vec::new(),
                            None,
                            Vec::new(),
                            &host.theme,
                            "",
                        ))
                    });
                    initial_panes.register(
                        "branches",
                        Screen::branches(branches, Generation::default(), STARTUP_LOADING),
                    );
                    initial_panes.focus(0);
                    initial_panes.register(
                        "stashes",
                        Screen::stashes(
                            cx.new(|_| {
                                views::stashes::Stashes::from_prepared(views::stashes::prepare(
                                    &[],
                                    "",
                                ))
                            }),
                            Generation::default(),
                            STARTUP_LOADING,
                        ),
                    );
                    initial_panes.focus(0);
                    initial_panes.register(
                        "remotes",
                        Screen::remotes(
                            cx.new(|_| views::remotes::Remotes::new(Vec::new())),
                            Generation::default(),
                            STARTUP_LOADING,
                        ),
                    );
                    initial_panes.focus(0);
                    initial_panes.register(
                        "tags",
                        Screen::tags(
                            cx.new(|_| views::tags::Tags::new(Vec::new())),
                            Generation::default(),
                            STARTUP_LOADING,
                        ),
                    );
                    initial_panes.focus(0);
                    initial_panes.register(
                        "worktrees",
                        Screen::worktrees(
                            cx.new(|_| views::worktrees::Worktrees::new(Vec::new(), &[])),
                            Generation::default(),
                            STARTUP_LOADING,
                        ),
                    );
                    initial_panes.focus(0);
                    initial_panes.register(
                        "reflog",
                        Screen::reflog(
                            cx.new(|_| views::reflog::Reflog::new(Vec::new())),
                            Generation::default(),
                            STARTUP_LOADING,
                        ),
                    );
                    initial_panes.focus(0);
                    start::mark("skeleton panes built");
                } else if let Some((path, handle)) = &repo {
                    start::mark("files status begin");
                    let described = std::thread::scope(|s| {
                        // Beside, not behind — the two loaders spawn together
                        // and are joined only once both are back; each
                        // overlaps its own describe with its read, the same
                        // floor the refresh wave pays. Joining each in
                        // sequence would put the reads on the launch path
                        // one after another.
                        let files = s.spawn(|| gitten_app::acquire::files(handle.as_ref()));
                        let parked = s.spawn(|| gitten_app::acquire::stashes(handle.as_ref()));
                        let remotes = s.spawn(|| gitten_app::acquire::remotes(handle.as_ref()));
                        let tags = s.spawn(|| gitten_app::acquire::tags(handle.as_ref()));
                        let worktrees = s.spawn(|| gitten_app::acquire::worktrees(handle.as_ref()));
                        let reflog = s.spawn(|| {
                            gitten_app::acquire::reflog(
                                handle.as_ref(),
                                views::reflog::REFLOG_ENTRIES,
                            )
                        });
                        let files_prepared = match files
                            .join()
                            .unwrap_or_else(|p| std::panic::resume_unwind(p))
                        {
                            Ok(loaded) => views::files::prepare(
                                &loaded.status,
                                &loaded.label,
                                std::collections::HashMap::new(),
                            ),
                            // Shown as a clean tree rather than failing the
                            // window: one bad status must not take the launch.
                            Err(e) => {
                                eprintln!("gitten: status failed, showing an empty pane: {e}");
                                views::files::prepare(
                                    &Default::default(),
                                    &handle.describe(),
                                    std::collections::HashMap::new(),
                                )
                            }
                        };
                        // The same trade for the stack: a failed read is an
                        // empty pane and a line on stderr, not a lost launch.
                        let stashes_prepared = match parked
                            .join()
                            .unwrap_or_else(|p| std::panic::resume_unwind(p))
                        {
                            Ok(loaded) => views::stashes::prepare(&loaded.stashes, &loaded.label),
                            Err(e) => {
                                eprintln!("gitten: stashes failed, showing an empty pane: {e}");
                                views::stashes::prepare(&[], &handle.describe())
                            }
                        };
                        let remotes_prepared = match remotes
                            .join()
                            .unwrap_or_else(|p| std::panic::resume_unwind(p))
                        {
                            Ok(loaded) => (
                                views::remotes::label(&loaded.label, loaded.remotes.len()),
                                loaded.remotes,
                            ),
                            Err(e) => {
                                eprintln!("gitten: remotes failed, showing an empty pane: {e}");
                                (views::remotes::label(&handle.describe(), 0), Vec::new())
                            }
                        };
                        let tags_prepared =
                            match tags.join().unwrap_or_else(|p| std::panic::resume_unwind(p)) {
                                Ok(loaded) => (
                                    views::tags::label(&loaded.label, loaded.tags.len()),
                                    loaded.tags,
                                ),
                                Err(e) => {
                                    eprintln!("gitten: tags failed, showing an empty pane: {e}");
                                    (views::tags::label(&handle.describe(), 0), Vec::new())
                                }
                            };
                        let worktrees_prepared = match worktrees
                            .join()
                            .unwrap_or_else(|p| std::panic::resume_unwind(p))
                        {
                            Ok(loaded) => (
                                views::worktrees::label(&loaded.label, loaded.worktrees.len()),
                                loaded.worktrees,
                            ),
                            Err(e) => {
                                eprintln!("gitten: worktrees failed, showing an empty pane: {e}");
                                (views::worktrees::label(&handle.describe(), 0), Vec::new())
                            }
                        };
                        let reflog_prepared = match reflog
                            .join()
                            .unwrap_or_else(|p| std::panic::resume_unwind(p))
                        {
                            Ok(loaded) => (
                                views::reflog::label(&loaded.label, loaded.entries.len()),
                                loaded.entries,
                            ),
                            Err(e) => {
                                eprintln!("gitten: reflog failed, showing an empty pane: {e}");
                                (views::reflog::label(&handle.describe(), 0), Vec::new())
                            }
                        };
                        (
                            files_prepared,
                            stashes_prepared,
                            remotes_prepared,
                            tags_prepared,
                            worktrees_prepared,
                            reflog_prepared,
                        )
                    });
                    start::mark("files status done");
                    let (
                        files_prepared,
                        stashes_prepared,
                        remotes_prepared,
                        tags_prepared,
                        worktrees_prepared,
                        reflog_prepared,
                    ) = described;
                    // Registration order is the *startup* order — commits is
                    // the root tenant, then the three sidebar panes join it.
                    // The number keys and ctrl-j walk the design's order
                    // (files → branches → stashes → commits), derived in
                    // [`DevShell::list_order`], so this list's order is only
                    // about who was here first. Registration focuses what it
                    // adds; the `focus(0)` calls put the keyboard back where
                    // it launched.
                    let files_label = files_prepared.label.clone();
                    initial_panes.register(
                        "files",
                        Screen::files(
                            cx.new(|_| views::files::Files::from_prepared(files_prepared)),
                            Generation::default(),
                            files_label,
                        ),
                    );
                    initial_panes.focus(0);
                    start::mark("files pane built");

                    // The branches panel beside it — the loader's five reads
                    // behind one spawn floor. A failed read shows an empty
                    // panel rather than failing the launch, for the same
                    // reason a bad status does; a failed `head` only costs
                    // the top row's honesty, which the pane's `warning`
                    // carries to the notice band once the shell stands.
                    start::mark("branches read begin");
                    let prepared = match gitten_app::acquire::branches(handle.as_ref()) {
                        Ok(loaded) => {
                            let mut prepared = views::branches::prepare(
                                loaded.local,
                                loaded.remotes,
                                loaded.head,
                                loaded.worktree_branches,
                                &host.theme,
                                &loaded.label,
                            );
                            prepared.warning = loaded.warning;
                            prepared
                        }
                        Err(e) => {
                            eprintln!("gitten: {e}, empty panel");
                            views::branches::prepare(
                                Vec::new(),
                                Vec::new(),
                                None,
                                Vec::new(),
                                &host.theme,
                                &handle.describe(),
                            )
                        }
                    };
                    start::mark("branches read done");
                    let label = prepared.label.clone();
                    let branches = cx.new(|_| views::branches::Branches::from_prepared(prepared));
                    initial_panes.register(
                        "branches",
                        Screen::branches(branches, Generation::default(), label),
                    );
                    initial_panes.focus(0);
                    start::mark("branches pane built");

                    // The stack, last in the cycle like its key is last on the
                    // number row.
                    let stashes_label = stashes_prepared.label.clone();
                    initial_panes.register(
                        "stashes",
                        Screen::stashes(
                            cx.new(|_| views::stashes::Stashes::from_prepared(stashes_prepared)),
                            Generation::default(),
                            stashes_label,
                        ),
                    );
                    initial_panes.focus(0);
                    start::mark("stashes pane built");
                    let (remotes_label, remotes) = remotes_prepared;
                    initial_panes.register(
                        "remotes",
                        Screen::remotes(
                            cx.new(|_| views::remotes::Remotes::new(remotes)),
                            Generation::default(),
                            remotes_label,
                        ),
                    );
                    initial_panes.focus(0);
                    let (tags_label, tags) = tags_prepared;
                    initial_panes.register(
                        "tags",
                        Screen::tags(
                            cx.new(|_| views::tags::Tags::new(tags)),
                            Generation::default(),
                            tags_label,
                        ),
                    );
                    initial_panes.focus(0);
                    let here = std::fs::canonicalize(path)
                        .unwrap_or_else(|_| path.clone())
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec();
                    let (worktrees_label, worktrees) = worktrees_prepared;
                    initial_panes.register(
                        "worktrees",
                        Screen::worktrees(
                            cx.new(move |_| views::worktrees::Worktrees::new(worktrees, &here)),
                            Generation::default(),
                            worktrees_label,
                        ),
                    );
                    initial_panes.focus(0);
                    let (reflog_label, reflog) = reflog_prepared;
                    initial_panes.register(
                        "reflog",
                        Screen::reflog(
                            cx.new(move |_| views::reflog::Reflog::new(reflog)),
                            Generation::default(),
                            reflog_label,
                        ),
                    );
                    initial_panes.focus(0);
                }
            }
            start::mark("view built");

            // First-paint evidence, and only when logging: the views count
            // rows as the list builds them (see `rendered`), so the counter
            // going non-zero is the first frame actually carrying content.
            // Polled at 5 ms rather than hooked into a render — a paint has
            // no callback, and this task dies as soon as it fires. The same
            // moment is where a `GITTEN_START_QUIT` run ends: the task quits
            // the process instead of only marking, so a wall clock around the
            // binary *is* the time to interactive. A window still appears —
            // GPUI draws nothing without one — for however long the road
            // takes.
            if start::on() || gitten_app::env::start_quit() {
                let drawn = rendered.clone();
                cx.spawn(async move |cx| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(5))
                        .await;
                    let n = drawn.get();
                    if n > 0 {
                        if start::on() {
                            start::mark(&format!("first rows drawn ({n})"));
                        }
                        if gitten_app::env::start_quit() {
                            // An error here means the window is already
                            // gone — the measurement is over either way.
                            cx.update(|cx| cx.quit());
                        }
                        break;
                    }
                })
                .detach();
            }

            let stats = stats::enabled().then(|| Stats::new(rendered, total, note, load));
            let focus = cx.focus_handle();
            let jobs = Runner::new();
            let submitter = jobs.submitter();
            let shell = cx.new(|_| DevShell {
                which: which_name,
                panes: initial_panes,
                main: main_screen,
                has_column,
                spot: match has_column {
                    true => Spot::List,
                    false => Spot::Main,
                },
                head: RefCell::new(None),
                availability: RefCell::new(None),
                request: Cell::new(0),
                loading: Cell::new(false),
                stats,
                rediff,
                repo,
                operation: None,
                bisect: None,
                clipboard: Default::default(),
                rebase_base: None,
                client_arm: None,
                jobs,
                submitter,
                // The skeleton's screens register one generation below this,
                // so the startup wave — the same `refresh_stale` a repository
                // switch runs — targets exactly them. A Ready launch acquired
                // its screens at the default generation and has no wave.
                generation: match skeleton {
                    true => wave_target,
                    false => Generation::default(),
                },
                refresh_id: 0,
                refresh_pending: 0,
                refresh_error: None,
                qa_deferred: Vec::new(),
                running: None,
                queued_write: None,
                repo_changed: Arc::new(AtomicU64::new(0)),
                repo_seen: 0,
                refresh_since: 0,
                repo_watch: None,
                repo_watch_path: None,
                repo_wave_at: Instant::now(),
                _window_subs: Vec::new(),
                show_message: false,
                input: None,
                prompt: None,
                search_live: None,
                over: Overrides::default(),
                open: None,
                error: None,
                error_is_load: false,
                notice: None,
                config: shell_config_path,
                first_render: Cell::new(false),
                title_memo: RefCell::new(None),
                os_title: RefCell::new(None),
                workspace: views::workspace::Workspace {
                    // A `diff <repo> <revspec>` launch asked for its rows by
                    // name: the centre is the launch view until the files
                    // cursor picks another file — [`LaunchHold`] walks the
                    // spend. A bare `diff` is the working tree and holds
                    // nothing; a fixture has no files pane to compete with.
                    launch: match &source {
                        Source::Repo { arg, .. } if which_name == "diff" && !arg.is_empty() => {
                            views::workspace::LaunchHold::Armed
                        }
                        _ => views::workspace::LaunchHold::Off,
                    },
                    // The rails' remembered widths ride the same file the
                    // row does: a session that matched its key restores both.
                    sidebar_w: resume.as_ref().and_then(|s| s.sidebar_w),
                    inspector_w: resume.as_ref().and_then(|s| s.inspector_w),
                    timeline_w: resume.as_ref().and_then(|s| s.timeline_w),
                    split_fraction: split,
                    ..Default::default()
                },
                drafts: std::collections::HashMap::new(),
                commit_confirm: false,
                pending_commit_key: None,
                last_fetch: None,
                last_push: None,
                status_memo: RefCell::new(None),
                palette_open: false,
                palette_sel: 0,
                palette_field: None,
                palette_sub: None,
                palette_query: String::new(),
                theme_picker_open: false,
                theme_picker_sel: 0,
                theme_picker_field: None,
                theme_picker_sub: None,
                theme_picker_query: String::new(),
                focus,
                focused: None,
                ongoing: Cell::default(),
                rail_drag: None,
                projects: Vec::new(),
                session_key: session_key.clone(),
                session_path: session_path.clone(),
                // A Ready launch restored above, straight into views that
                // hold rows. The skeleton restores with the wave — into an
                // empty list would clamp the row away — through the same
                // `pending_restore` a repository switch hands its wave.
                pending_restore: match (&resume, skeleton) {
                    (Some(session), true) => Some(session.top),
                    _ => None,
                },
            });
            {
                let shell = shell.clone();
                shell.update(cx, |shell, cx| {
                    // Looking at the window is itself a reason to re-read the
                    // repository — whatever changed, changed in what was on
                    // screen before. It stamps the flag rather than firing
                    // the wave so the same debounce and rate floor decide.
                    let sub = cx.observe_window_activation(window, |this, window, _| {
                        if window.is_window_active() {
                            this.repo_changed.fetch_max(epoch_ms(), Ordering::Relaxed);
                        }
                    });
                    shell._window_subs.push(sub);
                    shell.sync_focus(cx);
                    // The workspace is the launch destination per the
                    // interaction contract: build the center, focus the
                    // files pane and schedule the preview on frame one.
                    // A fixture has no files pane — `enter_workspace`
                    // focuses nothing and the preview early-outs — and a
                    // skeleton's rows arrive with its wave, which re-aims
                    // the preview on landing.
                    shell.enter_workspace(cx);
                    // A Ready launch's panes stand without a wave, so the
                    // degraded-read warning a `finish_refresh` would say at
                    // wave end is said here instead — the same band, the
                    // same once.
                    if let Some(Screen::Branches { view, .. }) = shell.panes.get("branches") {
                        if let Some(warning) = view.read(cx).take_warning() {
                            shell.set_notice(warning);
                        }
                    }
                    // Frame one already names its commit: schedule the
                    // newest one's diff through the same guarded rails
                    // every later selection rides. The header and the
                    // band are up before the first paint; the rows land
                    // on the next executor pump. The skeleton has no rows
                    // yet — its preview is scheduled by `finish_refresh`
                    // when the wave lands, the way a switch's is.
                    if skeleton {
                        shell.refresh_stale(cx);
                    } else {
                        shell.sync_operation();
                        shell.sync_main_diff(cx);
                    }
                    // The QA doors, last and once — see `qa`. After the
                    // launch destination, so a door overrules the default
                    // rather than racing it: `GITTEN_QA_VIEW=history` opens
                    // on History and never on a frame of Changes.
                    shell.apply_doors(&doors, cx);
                });
                #[cfg(feature = "verify")]
                verify::adopt(&shell, cx);
            }
            {
                let shell = shell.downgrade();
                cx.spawn(async move |cx: &mut AsyncApp| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                    if shell.update(cx, |shell, cx| shell.drain_jobs(cx)).is_err() {
                        break;
                    }
                })
                .detach();
            }
            // The repository watcher's half of the flag-and-poll shape the
            // config watcher's is: the callback stamps, this tick decides —
            // including keeping the watch pointed at the repository a switch
            // moved the window to, which is why the watcher lives behind the
            // pump and not at launch.
            {
                let shell = shell.downgrade();
                cx.spawn(async move |cx: &mut AsyncApp| loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    if shell
                        .update(cx, |shell, cx| shell.note_repo_event(cx))
                        .is_err()
                    {
                        break;
                    }
                })
                .detach();
            }
            // Persist as you scroll, so any kind of death keeps the position:
            // `dev.sh` kills the process, and nothing runs on the way out.
            // Only on change, so an idle window writes nothing at all. The
            // key, the row and the rail widths are read off the shell per
            // tick rather than held from startup, so one task serves every
            // repository a switch puts under the window — and dies with it.
            {
                let path = session_path.clone();
                let weak = shell.downgrade();
                cx.spawn(async move |cx: &mut AsyncApp| {
                    let mut last = weak
                        .update(cx, |shell, cx| {
                            (
                                shell.session_key.clone(),
                                shell.session_top(cx),
                                (
                                    shell.workspace.sidebar_w,
                                    shell.workspace.inspector_w,
                                    shell.workspace.timeline_w,
                                    shell.workspace.split_fraction,
                                ),
                            )
                        })
                        .unwrap_or_default();
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(400))
                            .await;
                        let now = weak.update(cx, |shell, cx| {
                            (
                                shell.session_key.clone(),
                                shell.session_top(cx),
                                (
                                    shell.workspace.sidebar_w,
                                    shell.workspace.inspector_w,
                                    shell.workspace.timeline_w,
                                    shell.workspace.split_fraction,
                                ),
                            )
                        });
                        let Ok(now) = now else {
                            break;
                        };
                        if now != last {
                            last = now.clone();
                            if let (key, Some(top), (sidebar_w, inspector_w, timeline_w, split)) =
                                now
                            {
                                session::save(
                                    &session::Session {
                                        key,
                                        top,
                                        sidebar_w,
                                        inspector_w,
                                        timeline_w,
                                        split: Some(split),
                                    },
                                    &path,
                                );
                            }
                        }
                    }
                })
                .detach();
            }
            cx.new(|cx| Root::new(shell, window, cx))
        },
    )
    .expect("failed to open window");
    start::mark("open_window returned");
    cx.activate(true);

    // Closing the last window must end the process — macOS keeps an
    // appless process alive otherwise.
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();

    // Last, not first: these two are the platform round trips of this
    // closure — ~20 ms measured between them, the single largest thing
    // here — and nothing on screen needs either. The cost is a first
    // touch, not a property of one call: whichever platform API runs
    // first after setup absorbs it (it moved with `set_menus`, then with
    // `on_window_closed`, as they were reordered), so both go *after* the
    // window rather than paying it on the way to frame zero. No event is
    // delivered to keys, menus or actions until this closure returns and
    // the event loop starts, so registering after the window exists races
    // nothing; the bar just fills in while frame zero paints.
    //
    // Four items, each an adapter onto a named command — see the note on
    // the `actions!`.
    cx.set_menus(vec![
        Menu {
            name: "gitten".into(),
            items: vec![
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::action("Quit", Quit),
            ],
            disabled: false,
        },
        // Not decoration: without an Edit menu macOS gives the window no
        // Copy item, and the OS is entitled to be asked. The keys work
        // either way — this is what makes them *discoverable*.
        Menu {
            name: "Edit".into(),
            items: vec![
                MenuItem::action("Copy", CopySelection),
                MenuItem::action("Select All", SelectAll),
            ],
            disabled: false,
        },
        // Where the rails' toggles live for the user who goes looking:
        // cmd-b is a convention nobody reads a help screen for, so the menu
        // is how it is found. Both items are the same adapters the strip
        // buttons are.
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action("Toggle Sidebar", ToggleSidebar),
                MenuItem::action("Toggle Second Rail", ToggleSecondary),
            ],
            disabled: false,
        },
    ]);
    start::mark("menus + close handler registered");
}

pub(crate) fn verifying() -> bool {
    #[cfg(feature = "verify")]
    return verify::requested();
    #[cfg(not(feature = "verify"))]
    false
}

pub(crate) fn bare_launch_view(args: &[String]) -> Option<View> {
    match gitten_app::cli::parse(args, View::Commits) {
        Request::Open { view, source } => match source {
            Source::Repo { path, arg } if path.as_os_str() == "." && arg.is_empty() => Some(view),
            _ => None,
        },
        Request::Help | Request::Config => None,
    }
}

/// A bare launch with nowhere to go: ask which repository to open.
///
/// First the latest recent repository that still opens — a Finder launch with
/// history lands where it was, with no click. Only with no history at all, or
/// nothing in it still a repository, does the system picker run: the first-ever
/// launch has nowhere to return to. Takes the list rather than loading it so a
/// test can hand in scratch paths without touching the real recent file.
pub(crate) fn open_recent(view: View, recents: &[std::path::PathBuf]) -> Option<Started> {
    for path in recents {
        let retry = Startup::new("gitten", View::Commits)
            .blurb("a git client")
            .extra(EXTRA)
            .args(vec![
                view.name().to_string(),
                path.to_string_lossy().into_owned(),
            ])
            .go();
        if let Ok(started) = retry {
            return Some(started);
        }
        // A clean checkout is still a repository: a working-tree `diff`
        // startup rejects an empty answer ("no changes"), while the window
        // itself accepts one (a write can clean the tree at runtime). Fall
        // back to the graph rather than skipping a repository that opens.
        if view != View::Commits {
            let fallback = Startup::new("gitten", View::Commits)
                .blurb("a git client")
                .extra(EXTRA)
                .args(vec![
                    View::Commits.name().to_string(),
                    path.to_string_lossy().into_owned(),
                ])
                .go();
            if let Ok(started) = fallback {
                return Some(started);
            }
        }
    }
    None
}

/// A bare launch with nowhere to go and no recent to return to: ask which
/// repository to open.
///
/// Inside the event loop because the platform picker lives there. A choice
/// retries the shared startup with that directory and builds the same window —
/// including the project-menu recording the open performs; anything else quits
/// quietly, and a directory that is still not a repository fails exactly as
/// the command line would have.
pub(crate) fn offer_repo_then_open(view: View, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = cx
            .update(|cx| {
                cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Open a git repository".into()),
                })
            })
            .await
            .ok()
            .and_then(|result| result.ok())
            .flatten()
            .and_then(|mut paths| paths.pop());
        match picked {
            Some(dir) => {
                let retry = Startup::new("gitten", View::Commits)
                    .blurb("a git client")
                    .extra(EXTRA)
                    .args(vec![
                        view.name().to_string(),
                        dir.to_string_lossy().into_owned(),
                    ])
                    .go();
                // Same clean-checkout rule as `open_recent`: a picked
                // repository opens even when its working tree is clean.
                let retry = match (retry, view) {
                    (Ok(started), _) => Ok(started),
                    (Err(_), v) if v != View::Commits => Startup::new("gitten", View::Commits)
                        .blurb("a git client")
                        .extra(EXTRA)
                        .args(vec![
                            View::Commits.name().to_string(),
                            dir.to_string_lossy().into_owned(),
                        ])
                        .go(),
                    (Err(exit), _) => Err(exit),
                };
                cx.update(|cx| match retry {
                    Ok(started) => open_main_window(Launch::Ready(started), cx),
                    Err(exit) => exit.finish(),
                });
            }
            None => cx.update(|cx| cx.quit()),
        }
    })
    .detach();
}

/// The window's own title — what macOS shows in Mission Control, the Window menu
/// and the tab bar. Not what is drawn in the strip: that is three separate
/// colours in [`DevShell::render`], because "gitten", the view and the repository
/// are three different kinds of thing and one grey run of text says so about
/// none of them.
///
/// `Started::title` is the shared one; this exists because the window is opened
/// after the `Started` has been taken apart, and reassembling it to ask would be
/// sillier than the two lines.
pub(crate) fn started_title(view: View, label: &str) -> String {
    format!("gitten · {} · {label}", view.name())
}

/// The window, and the one decision in it worth writing down: **there is no
/// system titlebar.**
///
/// `WindowOptions::default()` leaves `appears_transparent: false`, which is an
/// opaque macOS titlebar — in system grey, titled with the executable's name
/// because `title` was never set — stacked directly on top of this app's own
/// 44-pixel strip. Two title bars, one of them nobody wrote.
///
/// So the strip *is* the titlebar. `traffic_light_position` is the inset of the
/// close button, and macOS uses that inset to size the band. The buttons are
/// centred from [`TITLE_H`], so they stay aligned when the strip grows. Dragging
/// still belongs to the platform: `app_owns_titlebar_drag` stays false.
///
/// A minimum size, because there is no useful window narrower than its own
/// gutters — the diff view's wrap budget bottoms out at eight characters and
/// says so — and the height is [`WINDOW_MIN_H`], because four stacked sections'
/// floors plus the two strips are more than any smaller number admits.
pub(crate) fn window_options(title: SharedString, geometry: Option<(f32, f32)>) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            appears_transparent: true,
            traffic_light_position: Some(point(px(LIGHTS_X), px((TITLE_H - 12.0) / 2.0))),
        }),
        window_min_size: Some(size(px(560.), px(WINDOW_MIN_H))),
        // A size only when the QA door asked for one — see `qa`. Left absent
        // the platform places and sizes the window, which is what a person
        // launching it wants and the one thing a door exists to overrule.
        window_bounds: geometry.map(|(w, h)| {
            gpui::WindowBounds::Windowed(gpui::Bounds {
                origin: Default::default(),
                size: gpui::size(gpui::px(w), gpui::px(h)),
            })
        }),
        ..Default::default()
    }
}
