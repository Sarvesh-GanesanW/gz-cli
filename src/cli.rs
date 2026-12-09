use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum OutputArg {
    #[default]
    Table,
    Json,
    Yaml,
    Csv,
}

#[derive(Parser, Debug)]
#[command(
    name = "gz",
    version,
    about = "Groundzero CLI - notebooks, lakehouse, ETL, MLOps and agents from one fast binary",
    after_help = NAMES_HELP
)]
pub struct Cli {
    #[arg(
        long,
        global = true,
        env = "GZ_PROFILE",
        help = "Config profile to use"
    )]
    pub profile: Option<String>,
    #[arg(
        long,
        global = true,
        env = "GZ_HOST",
        help = "Override ALL derived service URLs (local dev/stubs only)"
    )]
    pub host: Option<String>,
    #[arg(
        long,
        global = true,
        env = "GZ_TOKEN",
        help = "Cognito ID token for one-off calls (prefer `gz auth login`)"
    )]
    pub token: Option<String>,
    #[arg(
        short,
        long,
        global = true,
        value_enum,
        default_value = "table",
        help = "Output format"
    )]
    pub output: OutputArg,
    #[arg(long, global = true, help = "Shortcut for --output json")]
    pub json: bool,
    #[arg(short, long, global = true, help = "Suppress spinners and hints")]
    pub quiet: bool,
    #[arg(short, long, global = true, action = clap::ArgAction::Count, help = "Verbose output (-v, -vv)")]
    pub verbose: u8,
    #[arg(long, global = true, help = "Max items to fetch and show")]
    pub limit: Option<usize>,
    #[arg(
        long,
        global = true,
        default_value = "60",
        help = "HTTP timeout in seconds"
    )]
    pub timeout: u64,
    #[arg(
        long,
        global = true,
        help = "Never ask; fail instead (e.g. when a name matches several things)"
    )]
    pub no_input: bool,
    #[command(subcommand)]
    pub command: Command,
}

const NAMES_HELP: &str = "\
Wherever a command takes the id of a project, job, notebook, dataset, dashboard, \
visualization, filter, agent, connection, compute size, warehouse, workspace, \
saved query, ontology model or lineage asset, its name works too (`gz jobs run DQC \
--compute small ...`); a value of digits only is an id. When a name matches more \
than one, gz asks which in a terminal; with -q, --no-input or no terminal it \
lists each one's command instead. Tab completion of names: gz completion --help";

#[derive(Args, Debug, Clone)]
pub struct BodyArgs {
    #[arg(
        long,
        value_name = "JSON|@FILE|@-",
        help = "Extra JSON body merged into the request (inline, @file, or @- for stdin)"
    )]
    pub data: Option<String>,
    #[arg(long, value_name = "K=V", help = "Query parameter (repeatable)")]
    pub query: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    #[command(about = "Verify config, auth, and endpoint reachability")]
    Doctor {
        #[arg(long, help = "Only check local config; skip network probes")]
        offline: bool,
    },
    #[command(about = "Set client, site, domain (prompts when no flags given)")]
    Configure(ConfigureArgs),
    #[command(about = "Manage config profiles")]
    Profile(ProfileArgs),
    #[command(about = "Sign in, sign out, and check status")]
    Auth(AuthArgs),
    #[command(about = "Lakehouse warehouses and namespaces")]
    Warehouse(WarehouseArgs),
    #[command(about = "SQL sessions, queries, and saved queries")]
    Sql(SqlArgs),
    #[command(about = "Tables: schema, snapshots, and maintenance")]
    Table(TableArgs),
    #[command(about = "Backups and backup schedules")]
    Backup(BackupArgs),
    #[command(about = "Governance: table policies, permissions, lineage")]
    Govern(GovernArgs),
    #[command(about = "Lakehouse tags and search")]
    Tags(TagsArgs),
    #[command(about = "Files and folders on storage connections")]
    Fs(FsArgs),
    #[command(about = "Data connections: schemas, tests, reads (datasets: `gz datasets`)")]
    Data(DataArgs),
    #[command(about = "ETL jobs: submit, status, logs, observability")]
    Jobs(JobsArgs),
    #[command(
        about = "Resource Master: every resource on the site, who created it and when",
        long_about = crate::cmd::resources::RESOURCES_ABOUT
    )]
    Resources(crate::cmd::resources::ResourcesArgs),
    #[command(about = "MLOps notebooks (Jupyter)")]
    Notebooks(NotebooksArgs),
    #[command(about = "MLflow models and experiments")]
    Models(ModelsArgs),
    #[command(about = "Agent builder: agents, runs, approvals")]
    Agents(AgentsArgs),
    #[command(about = "AI chat runs and conversations")]
    Chat(ChatArgs),
    #[command(about = "Log exports and schedules")]
    Logs(LogsArgs),
    #[command(about = "Runtime environments (DuckDB / Spark)")]
    Rte(RteArgs),
    #[command(about = "Site settings")]
    Sites(SitesArgs),
    #[command(about = "Raw escape hatch: call any service endpoint")]
    Request(RequestArgs),
    #[command(about = "Interactive terminal UI")]
    Tui,
    #[command(about = "DE/ML projects and jobs registry")]
    Projects(ProjectsArgs),
    #[command(about = "Designer: datasets, dashboards, visualizations, filters")]
    Designer(DesignerArgs),
    #[command(about = "Workspaces")]
    Workspaces(WorkspacesArgs),
    #[command(about = "Schedules")]
    Schedules(SchedulesArgs),
    #[command(about = "Permissions")]
    Permissions(PermissionsArgs),
    #[command(about = "Connections registry")]
    Connections(ConnectionsArgs),
    #[command(
        about = "Print the shell completion script (real names too); --help shows the setup",
        alias = "completions",
        after_help = crate::complete::scripts::SETUP_HELP
    )]
    Completion(CompletionArgs),
    #[command(about = "Update gz to the latest release")]
    Update(UpdateArgs),
    #[command(
        about = "Admin: users, groups, chat budgets, sites, git repositories, migrations, email, billing"
    )]
    Admin(AdminArgs),
    #[command(about = "Search everything you can access")]
    Search(SearchArgs),
    #[command(
        about = "AI assistant for this folder: reads, edits, and runs with your permission",
        alias = "assist"
    )]
    Code(CodeArgs),
    #[command(
        about = "Connect AI tools (Claude Code, Codex, Cursor, VS Code) to Groundzero's MCP server"
    )]
    Mcp(McpArgs),
    #[command(
        about = "Run a local Python file on Groundzero compute and stream its logs",
        after_help = crate::cmd::run_wait::EXIT_CODES_HELP
    )]
    Run(RunArgs),
    #[command(about = "Sync a folder of job files with a DE/ML project (push, --pull, --watch)")]
    Sync(SyncArgs),
    #[command(about = "Your account's AI usage: tokens, cost, and budget")]
    Usage(UsageArgs),
    #[command(
        about = "Flow Builder: flows, drafts, versions, runs, triggers, backfills, file feeds"
    )]
    Flows(FlowsArgs),
    #[command(about = "What gz may do without asking: saved local rules and chat approvals")]
    Approvals(ApprovalsArgs),
    #[command(about = "Datasets: list them or get one (same as `gz designer datasets`)")]
    Datasets(DatasetsArgs),
    #[command(
        about = "Skills for gz code: list, install (git URL or folder), switch on/off, verify"
    )]
    Skills(SkillsArgs),
    #[command(about = "Plugins: bundles of skills installed together (skills only, nothing runs)")]
    Plugins(PluginsArgs),
    #[command(
        about = "Fix a failed job run with gz code (same as `gz jobs fix`)",
        long_about = FIX_ABOUT
    )]
    Fix(FixArgs),
    #[command(
        about = "What changed in a table between two snapshots: commits, schema, rows",
        long_about = DIFF_ABOUT
    )]
    Diff(DiffArgs),
    #[command(
        about = "Find the snapshot where a table started failing a check",
        long_about = BISECT_ABOUT
    )]
    Bisect(BisectArgs),
    #[command(
        about = "Where a number comes from: dataset, tables, snapshots, the runs that wrote them",
        long_about = EXPLAIN_ABOUT
    )]
    Explain(ExplainArgs),
    #[command(
        about = "What depends on a table, column or changed job file: tables, jobs, datasets, dashboards, agents",
        long_about = IMPACT_ABOUT
    )]
    Impact(ImpactArgs),
    #[command(
        about = "Data quality on lakehouse tables: run checks, branch verdicts, the publish gate, past results",
        long_about = QUALITY_ABOUT
    )]
    Quality(crate::cmd::quality::QualityArgs),
    #[command(about = "Admin audits: every agent's access, approvals, owner, runs and findings")]
    Audit(crate::cmd::audit::AuditArgs),
    Status(crate::cmd::status::StatusArgs),
    Open(crate::cmd::open::OpenArgs),
    #[command(
        about = "Write a file to attach to a bug report: version, platform, redacted settings, recent errors"
    )]
    BugReport(crate::cmd::bug_report::BugReportArgs),
    #[command(about = "Who can do what on lakehouse tables, and why")]
    Access(crate::cmd::access_why::AccessArgs),
    #[command(
        about = "Review job changes: code diff, impact, a try run on branches, rows, quality, verdict",
        long_about = crate::cmd::review::REVIEW_ABOUT
    )]
    Review(crate::cmd::review::ReviewArgs),
}

const QUALITY_ABOUT: &str = "Data quality on lakehouse tables.

A job run checks a table with runTableDataQualityChecks. In a `gz jobs try` \
run that checks the branch the run wrote and records a verdict on it: passed \
or failed, for that branch's snapshot. With the gate on, `gz jobs publish` \
needs a passing verdict on each branch's current head. resultsTable= (or \
saveDataQualityResults) also appends every check's result to a table, and \
links it to the checked table so `gz quality history` finds it. `gz quality \
check` runs the checks now, from the terminal.

Anyone who can alter the table can also write a verdict by hand: the gate \
stops mistakes, not a determined admin.

Examples:
  gz quality show Lineage.sales.orders
  gz quality require Lineage.sales.orders          turn the gate on (--off: off)
  gz quality check Lineage.sales.orders --project 1999 --severity outliers=error
  gz quality history Lineage.sales.orders --failed --limit 50
  gz quality history Lineage.sales.orders --results Lineage.dq.results";

const EXPLAIN_ABOUT: &str = "Where a number on a dashboard comes from.

gz follows a figure back through the platform: the visualization's measure \
and the filters it applies, the dataset's definition, the lakehouse tables \
it reads, the snapshot each table was at, the job run that wrote that \
snapshot (and how sure that is), the run's code version, and the \
tables upstream. With --at it uses the snapshots current at that time and \
lists the commits each input has had since, so you can see whether the \
inputs moved.

It only reads. A snapshot a job run committed names the run; for older \
snapshots runs are matched by commit time and Spark application. The trace \
says which.

Examples:
  gz explain dashboard Executive-Working-Capital-Overview
  gz explain dashboard 1114 --viz WC-YearChart --at 2026-09-16
  gz explain viz 1717
  gz explain dataset WC-YeartoQuarter --depth 2
  gz explain sql \"SELECT sum(amount) FROM sales.orders\" --warehouse Lineage
  gz explain dashboard 1114 -o json          the whole trace, for a script";

/// Options every `gz explain` subject takes.
#[derive(Args, Debug, Clone)]
pub struct ExplainOptions {
    #[arg(
        long,
        value_name = "TIME",
        help = "Trace as of a past UTC date or time (2026-09-16, 2026-09-16T08:00): the snapshots current then, and the commits since"
    )]
    pub at: Option<String>,
    #[arg(
        long,
        default_value = "1",
        value_parser = clap::value_parser!(u8).range(1..=10),
        help = "Levels of upstream lineage to follow per table (1-10)"
    )]
    pub depth: u8,
}

#[derive(Args, Debug)]
pub struct ExplainArgs {
    #[command(subcommand)]
    pub target: ExplainTarget,
}

#[derive(Subcommand, Debug)]
pub enum ExplainTarget {
    #[command(about = "Every figure on a dashboard, or one with --viz")]
    Dashboard {
        #[arg(help = "Dashboard id or name")]
        dashboard: String,
        #[arg(long, help = "Only this visualization (id or name)")]
        viz: Option<String>,
        #[command(flatten)]
        options: ExplainOptions,
    },
    #[command(about = "One visualization", alias = "visualization")]
    Viz {
        #[arg(help = "Visualization id or name")]
        visualization: String,
        #[command(flatten)]
        options: ExplainOptions,
    },
    #[command(about = "One dataset")]
    Dataset {
        #[arg(help = "Dataset id or name")]
        dataset: String,
        #[command(flatten)]
        options: ExplainOptions,
    },
    #[command(about = "The tables a SQL query reads (text or @file.sql)")]
    Sql {
        #[arg(help = "The query, or @file.sql")]
        query: String,
        #[arg(
            long,
            help = "Warehouse the query runs on (default: the one gz sql uses)"
        )]
        warehouse: Option<String>,
        #[arg(long, help = "Database for table names written without one")]
        database: Option<String>,
        #[command(flatten)]
        options: ExplainOptions,
    },
}

/// How `gz diff` and `gz bisect` name a point in a table's history.
const REF_HELP: &str = "a branch, a tag, a snapshot id, `current`, `previous`, or a UTC date or time (2026-09-16, 2026-09-16T08:00)";

const DIFF_ABOUT: &str = "What changed in a lakehouse table between two snapshots.

Without --rows gz reads the table's history only: the commits between the two \
snapshots and the record and file counts each one recorded. That is instant \
and starts nothing.

--rows compares the rows themselves on a SQL session (the one `gz sql` uses; \
it is stopped afterwards unless --keep-session): schema changes, rows added \
and removed, and a few sample rows. With --key gz matches rows by those \
columns, so it also tells which rows changed and in which columns.

Examples:
  gz diff sales.orders                         the last commit, from the history
  gz diff sales.orders --rows                  the last commit, row by row
  gz diff sales.orders --from 2026-09-01 --key order_id
  gz diff sales.orders --from release --to audit --rows --sample 20
  gz diff sales.orders --rows -o json          everything, for a script";

#[derive(Args, Debug)]
pub struct DiffArgs {
    #[arg(help = "Table as database.table")]
    pub table: String,
    #[arg(long, value_name = "REF", default_value = "previous", help = format!("The older side: {REF_HELP}"))]
    pub from: String,
    #[arg(
        long,
        value_name = "REF",
        default_value = "current",
        help = "The newer side, named the same way"
    )]
    pub to: String,
    #[arg(long, help = "Compare the rows themselves (runs SQL on a session)")]
    pub rows: bool,
    #[arg(
        long,
        value_name = "COLUMNS",
        value_delimiter = ',',
        help = "Columns that identify a row, to tell changed rows from added and removed ones (implies --rows)"
    )]
    pub key: Vec<String>,
    #[arg(
        long,
        value_name = "N",
        default_value = "5",
        value_parser = clap::value_parser!(u32).range(0..=100),
        help = "Sample rows shown for each kind of change (0 for none)"
    )]
    pub sample: u32,
    #[command(flatten)]
    pub shell: ShellArgs,
}

const BISECT_ABOUT: &str = "Find the snapshot where a lakehouse table started failing a check.

A check is SQL that returns the bad rows: a snapshot fails when the check \
returns any. Give it as a condition (--where \"amount < 0\") or as a whole \
query that reads the table as {table} (--check, or --check @file.sql).

gz tests the newest snapshot (--bad) and the oldest one kept (or --good), then \
halves the commits in between, so a long history takes a handful of queries. \
It reports the first failing snapshot, what that commit changed, and the \
job run that wrote it (or, for older snapshots, its Spark application). The queries run on a SQL session (the one \
`gz sql` uses; it is stopped afterwards unless --keep-session).

Examples:
  gz bisect sales.orders --where \"amount < 0\"
  gz bisect sales.orders --check \"SELECT order_id FROM {table} GROUP BY order_id HAVING count(*) > 1\"
  gz bisect sales.orders --where \"country IS NULL\" --good 2026-09-01
  gz bisect sales.orders --check @checks/orders.sql --code     then hand it to gz code";

#[derive(Args, Debug)]
pub struct BisectArgs {
    #[arg(help = "Table as database.table")]
    pub table: String,
    #[arg(
        long = "where",
        value_name = "CONDITION",
        conflicts_with = "check",
        required_unless_present = "check",
        help = "Rows matching this condition are bad"
    )]
    pub condition: Option<String>,
    #[arg(
        long,
        value_name = "SQL|@FILE",
        help = "A query that returns the bad rows, reading the table as {table}"
    )]
    pub check: Option<String>,
    #[arg(long, value_name = "REF", help = format!("A snapshot known to pass (default: the oldest one kept): {REF_HELP}"))]
    pub good: Option<String>,
    #[arg(
        long,
        value_name = "REF",
        default_value = "current",
        help = "A snapshot known to fail, named the same way"
    )]
    pub bad: String,
    #[arg(long, help = "Open gz code with what was found as a prepared message")]
    pub code: bool,
    #[command(flatten)]
    pub shell: ShellArgs,
}

const FIX_ABOUT: &str = "Fix a failed job run with gz code.

gz finds the job's newest failed run (or --run), reads its status, log \
excerpt and config, puts the job's code in the folder (like `gz sync --pull`, \
asking before it replaces local edits), and opens gz code there with a \
prepared message in its input box: find the root cause, make the smallest \
fix, show the diff, then — with your approval — `gz sync` the file and rerun \
the job. Nothing is sent until you press Enter, and gz code asks before \
every change and command.

A run that is still going is never touched: gz reads only the logs of runs \
that are over.

Examples:
  gz fix clean-orders                    newest failed run, project from this folder
  gz jobs fix 1006 --project 1000 --dir fixes
  gz fix clean-orders --run 0123…cdef --compute 1003 --rte gz-rte-spark-pytorch:1.0.0
  gz fix clean-orders --print | less     the evidence and the prompt only";

#[derive(Args, Debug)]
pub struct FixArgs {
    #[arg(help = "Job id or name")]
    pub job: String,
    #[arg(
        long,
        help = "Project id or name (default: the folder's `gz sync` project, else the project that has the job)"
    )]
    pub project: Option<i64>,
    #[arg(
        long,
        value_name = "RUN_ID",
        help = "Fix this run instead of the newest failed one"
    )]
    pub run: Option<String>,
    #[arg(
        long,
        default_value = ".",
        help = "Folder for the job file and gz code (created if missing)"
    )]
    pub dir: String,
    #[arg(
        long,
        help = "Print the evidence and the prompt instead of starting gz code"
    )]
    pub print: bool,
    #[arg(
        long,
        help = "Compute size id or name for the rerun (see `gz rte compute`)"
    )]
    pub compute: Option<i64>,
    #[arg(long, help = "Runtime image for the rerun (see `gz rte list`)")]
    pub rte: Option<String>,
}

#[derive(Args, Debug)]
pub struct SkillsArgs {
    #[command(subcommand)]
    pub action: SkillsAction,
}

/// How an install is confirmed.
#[derive(Args, Debug, Clone, Copy)]
pub struct ConsentArgs {
    #[arg(long, short = 'y', help = "Don't ask (needed when not interactive)")]
    pub yes: bool,
    #[arg(
        long,
        help = "With --yes, install even with MEDIUM warnings (HIGH findings always refuse)"
    )]
    pub accept_warnings: bool,
}

#[derive(Subcommand, Debug)]
pub enum SkillsAction {
    #[command(about = "Every skill with its status, source and bundle")]
    List,
    #[command(about = "One skill: description, files, source, commit and findings")]
    Show { name: String },
    #[command(
        about = "Install from an https:// git URL (#subdir, @ref), github:owner/repo[/subdir][@ref], or a local folder"
    )]
    Install {
        source: String,
        #[arg(long, value_delimiter = ',', help = "Install only these skills (a,b)")]
        skills: Option<Vec<String>>,
        #[arg(long, help = "Replace skills that are already installed")]
        replace: bool,
        #[command(flatten)]
        consent: ConsentArgs,
    },
    #[command(about = "Reinstall installed skills from their source (all, or one)")]
    Update {
        name: Option<String>,
        #[command(flatten)]
        consent: ConsentArgs,
    },
    #[command(about = "Delete a skill from the personal skills folder")]
    Remove {
        name: String,
        #[arg(long, short = 'y', help = "Don't ask")]
        yes: bool,
    },
    #[command(about = "Switch a skill on")]
    Enable { name: String },
    #[command(about = "Switch a skill off")]
    Disable { name: String },
    #[command(
        about = "Check installed skills against the lockfile; --accept trusts a changed one"
    )]
    Verify {
        #[arg(
            long,
            value_name = "NAME",
            help = "Re-scan a changed skill and trust it as it is now"
        )]
        accept: Option<String>,
        #[arg(long, short = 'y', help = "Don't ask")]
        yes: bool,
    },
    #[command(about = "Extra skill folders (each a parent of skill folders)")]
    Folders {
        #[command(subcommand)]
        action: Option<SkillFoldersAction>,
    },
    #[command(about = "The site's team skills: list them or sync them now")]
    Team {
        #[command(subcommand)]
        action: TeamSkillsAction,
    },
    #[command(
        about = "Turn on a team or project skill with MEDIUM warnings, for its current version only"
    )]
    Trust {
        name: String,
        #[arg(long, short = 'y', help = "Don't ask")]
        yes: bool,
    },
    #[command(
        about = "Publish a personal skill as a team skill for everyone on the site (site admins)"
    )]
    Publish {
        name: String,
        #[command(flatten)]
        consent: ConsentArgs,
    },
    #[command(about = "Remove a team skill for everyone on the site (site admins)")]
    Unpublish {
        name: String,
        #[arg(long, short = 'y', help = "Don't ask")]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum TeamSkillsAction {
    #[command(about = "Team skills on the server: who updated them, when, and their local status")]
    List,
    #[command(about = "Download new and changed team skills now and remove deleted ones")]
    Sync,
}

#[derive(Subcommand, Debug)]
pub enum SkillFoldersAction {
    #[command(about = "Register a folder of skills")]
    Add { path: std::path::PathBuf },
    #[command(about = "Unregister a folder (its skills stay on disk)")]
    Remove { path: std::path::PathBuf },
}

#[derive(Args, Debug)]
pub struct PluginsArgs {
    #[command(subcommand)]
    pub action: PluginsAction,
}

#[derive(Subcommand, Debug)]
pub enum PluginsAction {
    #[command(about = "Installed bundles and their skills")]
    List,
    #[command(about = "Install every skill of a bundle (same sources as `gz skills install`)")]
    Install {
        source: String,
        #[arg(long, help = "Replace skills that are already installed")]
        replace: bool,
        #[command(flatten)]
        consent: ConsentArgs,
    },
    #[command(about = "Remove every skill a bundle installed")]
    Remove {
        bundle: String,
        #[arg(long, short = 'y', help = "Don't ask")]
        yes: bool,
    },
}

#[derive(Args, Debug)]
pub struct ApprovalsArgs {
    #[command(subcommand)]
    pub action: ApprovalsAction,
}

#[derive(Subcommand, Debug)]
pub enum ApprovalsAction {
    #[command(about = "List saved local rules and chat approvals, with ids to revoke")]
    List {
        #[arg(
            long,
            help = "Also list this conversation's \"for this chat\" approvals"
        )]
        conversation: Option<String>,
        #[arg(long, help = "Local rules for every folder, not just this one")]
        all: bool,
    },
    #[command(about = "Revoke one entry by its id from `gz approvals list` (e.g. L1, C1, A1)")]
    Revoke {
        id: String,
        #[arg(long, help = "Conversation the C ids belong to (same as for list)")]
        conversation: Option<String>,
        #[arg(long, help = "Ids refer to the --all listing")]
        all: bool,
    },
}

#[derive(Args, Debug)]
pub struct FlowsArgs {
    #[command(subcommand)]
    pub action: FlowsAction,
}

#[derive(Subcommand, Debug)]
pub enum FlowsAction {
    #[command(about = "List the flows you may see, with their last run and next firing")]
    List {
        #[arg(
            long,
            value_name = "PROJECT",
            help = "Only flows of this DE/ML project (repeatable)"
        )]
        project: Vec<i64>,
        #[arg(
            long,
            help = "Add the home view: trigger kinds, next run, recent runs, what needs you"
        )]
        summary: bool,
    },
    #[command(about = "One flow: its settings, draft revision and the draft's problems")]
    Get { flow: i64 },
    #[command(
        about = "Create a flow, empty or from a draft file or a template",
        after_help = "Examples:\n  gz flows create --project 3 --name nightly-load\n  \
                      gz flows create --project 3 --name review -f flow.yaml\n  \
                      gz flows create --project 3 --name orders --template etl_then_email\n\
                      Templates: gz flows templates · a draft to start from: gz flows init"
    )]
    Create {
        #[arg(long, help = "DE/ML project id or name the flow belongs to")]
        project: i64,
        #[arg(long, help = "Flow name (1-100 characters)")]
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(
            short,
            long,
            value_name = "FILE",
            help = "Start from this draft (.yaml, .yml or .json)"
        )]
        file: Option<String>,
        #[arg(
            long,
            value_name = "TEMPLATE",
            conflicts_with = "file",
            help = "Start from a template's draft (ids: gz flows templates)"
        )]
        template: Option<String>,
    },
    #[command(about = "Change a flow's name, description, owner, pause or run limit")]
    Update {
        flow: i64,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, help = "Hand the flow to this user (needs All on it)")]
        owner: Option<String>,
        #[arg(
            long,
            value_name = "N",
            value_parser = clap::value_parser!(u32).range(1..=50),
            help = "Runs of this flow that may be active at once (1-50)"
        )]
        max_active_runs: Option<u32>,
    },
    #[command(about = "Pause a flow: its triggers stop starting runs")]
    Pause { flow: i64 },
    #[command(about = "Resume a paused flow's triggers")]
    Resume { flow: i64 },
    #[command(about = "Delete a flow with its versions, triggers and run history")]
    Delete {
        flow: i64,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(about = "Write a commented draft file to start a flow from")]
    Init {
        #[arg(default_value = "flow.yaml")]
        path: String,
        #[arg(
            long,
            help = "Write this template's draft instead (gz flows templates)"
        )]
        template: Option<String>,
        #[arg(long, help = "Overwrite the file if it exists")]
        force: bool,
    },
    #[command(about = "Templates a new flow can start from")]
    Templates,
    #[command(
        about = "Every step kind with its ports and settings, or one kind in full",
        after_help = crate::cmd::flows::STEP_KINDS_HELP
    )]
    StepKinds {
        #[arg(help = "A kind, e.g. repeat_until, for its settings and what it still needs")]
        kind: Option<String>,
    },
    #[command(
        about = "A flow's draft: pull, push, edit, validate, and test pins",
        after_help = crate::cmd::flows::DRAFT_HELP
    )]
    Draft {
        #[command(subcommand)]
        action: FlowDraftAction,
    },
    #[command(about = "Published versions: list, show, publish the draft, choose the live one")]
    Versions {
        #[command(subcommand)]
        action: FlowVersionsAction,
    },
    #[command(
        about = "Run the live version now, or test the draft, and follow it step by step",
        after_help = "Examples:\n  gz flows run 12 --param region=EU\n  \
                      gz flows run 12 --test --stop-after load\n  \
                      gz flows run 12 --test --continue-from <run> --input-from last-run\n\
                      A test runs the saved draft; steps that change things outside are \
                      not run unless named in --allow-real-run."
    )]
    Run(FlowRunArgs),
    #[command(about = "A flow's runs: list, show (live), cancel, rerun")]
    Runs {
        #[command(subcommand)]
        action: FlowRunsAction,
    },
    #[command(about = "Waits of a run: list them, answer an approval, remind its approvers")]
    Waits {
        #[command(subcommand)]
        action: FlowWaitsAction,
    },
    #[command(about = "Schedules, webhooks, file-feed and table triggers")]
    Triggers {
        #[command(subcommand)]
        action: FlowTriggersAction,
    },
    #[command(about = "Run a flow for past dates: list, create, cancel")]
    Backfills {
        #[command(subcommand)]
        action: FlowBackfillsAction,
    },
    #[command(about = "What one run costs, live version against the draft, step by step")]
    Cost {
        flow: i64,
        #[arg(
            short,
            long,
            value_name = "FILE",
            help = "Price this draft file instead of the saved draft"
        )]
        file: Option<String>,
    },
    #[command(about = "Verified senders an email or approval step of the flow may send from")]
    MailSenders { flow: i64 },
    #[command(about = "Whether you are a Groundzero Flows connection's service account")]
    ServiceAccount,
    #[command(about = "File feeds: watch a folder and load new files into a lakehouse table")]
    Feeds {
        #[command(subcommand)]
        action: FileFeedsAction,
    },
}

#[derive(Subcommand, Debug)]
pub enum FlowDraftAction {
    #[command(about = "Write a flow's draft to a YAML file (or stdout with -f -)")]
    Pull {
        flow: i64,
        #[arg(
            short,
            long,
            value_name = "FILE",
            help = "Where to write it (default flow-<id>.yaml; - for stdout)"
        )]
        file: Option<String>,
        #[arg(long, help = "Overwrite the file if it exists")]
        force: bool,
    },
    #[command(about = "Save a draft file as the flow's draft")]
    Push {
        flow: i64,
        #[arg(short, long, value_name = "FILE")]
        file: String,
        #[arg(
            long,
            value_name = "N",
            help = "The draft revision you started from (read from a pulled file's header)"
        )]
        revision: Option<i64>,
        #[arg(
            long,
            conflicts_with = "revision",
            help = "Save over whatever is saved now, even if someone saved since you pulled"
        )]
        force: bool,
    },
    #[command(about = "Edit the draft in $VISUAL/$EDITOR, check it, and save it")]
    Edit { flow: i64 },
    #[command(about = "List a draft's problems: a saved flow's, or a file's without saving it")]
    Validate {
        #[arg(
            required_unless_present = "file",
            help = "A flow whose saved draft to check"
        )]
        flow: Option<i64>,
        #[arg(
            short,
            long,
            value_name = "FILE",
            conflicts_with = "flow",
            help = "A draft file to check"
        )]
        file: Option<String>,
    },
    #[command(about = "Keep a step's output from a run where it passed, for later draft tests")]
    Pin {
        flow: i64,
        #[arg(help = "The step's id")]
        step: String,
        #[arg(long, value_name = "RUN", help = "The run whose output to keep")]
        from_run: String,
    },
    #[command(about = "Drop a step's pinned test output")]
    Unpin {
        flow: i64,
        #[arg(help = "The step's id")]
        step: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum FlowVersionsAction {
    #[command(about = "Published versions, newest first")]
    List { flow: i64 },
    #[command(about = "One version's definition (-o yaml for the whole document)")]
    Show { flow: i64, version: i64 },
    #[command(about = "Publish the saved draft as the next version and make it live")]
    Publish {
        flow: i64,
        #[arg(long, help = "What changed, shown in the version list")]
        note: Option<String>,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(about = "Make another published version the one triggers run (roll back)")]
    SetLive {
        flow: i64,
        version: i64,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
}

#[derive(Args, Debug)]
pub struct FlowRunArgs {
    pub flow: i64,
    #[arg(
        long = "param",
        value_name = "NAME=VALUE",
        help = "Run parameter over the flow's default (repeatable; values may be JSON)"
    )]
    pub params: Vec<String>,
    #[arg(
        long = "params",
        value_name = "JSON|@FILE",
        help = "Run parameters as a JSON object"
    )]
    pub params_file: Option<String>,
    #[arg(
        long,
        help = "Test the saved draft instead of running the live version"
    )]
    pub test: bool,
    #[arg(
        long,
        value_name = "STEP",
        requires = "test",
        help = "Test: run nothing after this step"
    )]
    pub stop_after: Option<String>,
    #[arg(
        long,
        value_name = "RUN",
        requires = "test",
        help = "Test: reuse the passed steps of this earlier test (\"test the rest\")"
    )]
    pub continue_from: Option<String>,
    #[arg(
        long,
        value_enum,
        requires = "test",
        help = "Test: take the input of the flow's newest real run, or the parameters given"
    )]
    pub input_from: Option<FlowTestInput>,
    #[arg(
        long,
        value_name = "STEP",
        requires = "test",
        help = "Test: run this step for real, as a real run would (repeatable)"
    )]
    pub allow_real_run: Vec<String>,
    #[arg(long, help = "Start the run and print its id without following it")]
    pub detach: bool,
    #[arg(
        long,
        short = 'y',
        help = "Don't ask before a real run (one that may change things outside)"
    )]
    pub yes: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FlowTestInput {
    /// The parameters and trigger of the flow's newest real run
    LastRun,
    /// The parameters given here (and the flow's defaults)
    Given,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FlowRunStatus {
    Queued,
    Running,
    Waiting,
    Succeeded,
    Failed,
    Cancelled,
    /// Runs that rerun another run
    Retried,
}

#[derive(Subcommand, Debug)]
pub enum FlowRunsAction {
    #[command(
        about = "Runs newest first, with counts per status (--limit per page, default 50, at most 500)"
    )]
    List {
        flow: i64,
        #[arg(long, value_enum, help = "Only runs with this status")]
        status: Option<FlowRunStatus>,
        #[arg(
            long,
            value_name = "RUN",
            help = "The next page: runs older than this run (the last one listed)"
        )]
        after: Option<String>,
    },
    #[command(about = "One run step by step: status, time, cost, waits and errors")]
    Show {
        flow: i64,
        run: String,
        #[arg(long, short = 'w', help = "Keep following it until it ends")]
        watch: bool,
    },
    #[command(about = "Cancel a run: at once when queued or waiting, else shortly")]
    Cancel {
        flow: i64,
        run: String,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(about = "Run a finished run again, whole or from one of its failed steps")]
    Rerun {
        flow: i64,
        run: String,
        #[arg(
            long,
            value_name = "STEP",
            help = "Start again from this failed step, keeping what ran before it"
        )]
        from_step: Option<String>,
        #[arg(long, help = "Start the rerun and print its id without following it")]
        detach: bool,
        #[arg(long, short = 'y', help = "Don't ask before rerunning a real run")]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum FlowWaitsAction {
    #[command(about = "A run's waits: approvals, timers and the work it waits on")]
    List { flow: i64, run: String },
    #[command(about = "Approve or reject an approval you are an approver of")]
    Decide {
        flow: i64,
        run: String,
        wait: i64,
        #[arg(long, conflicts_with = "reject", required_unless_present = "reject")]
        approve: bool,
        #[arg(long)]
        reject: bool,
        #[arg(long, help = "Note kept with the decision (at most 2000 characters)")]
        comment: Option<String>,
    },
    #[command(about = "Email an open approval's approvers again (at most once in 15 minutes)")]
    Remind { flow: i64, run: String, wait: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FlowTriggerKind {
    /// Run on a cron schedule
    Schedule,
    /// Run when a URL is called with the trigger's token
    Webhook,
    /// Run when a file feed finishes a batch
    FileFeed,
    /// Run when a lakehouse table changes
    TableChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FlowCatchUp {
    /// Run only the latest missed date
    LatestOnly,
    /// Run every missed date
    EveryMissed,
}

/// A trigger's settings, as flags; which apply depends on its kind.
#[derive(Args, Debug)]
pub struct FlowTriggerSettings {
    #[arg(
        long,
        value_name = "CRON",
        help = "Schedule: five-field cron, e.g. \"0 2 * * *\""
    )]
    pub cron: Option<String>,
    #[arg(
        long,
        value_name = "ZONE",
        help = "Schedule: IANA time zone, e.g. Europe/London"
    )]
    pub time_zone: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "Schedule: what to run for dates missed while down"
    )]
    pub catch_up: Option<FlowCatchUp>,
    #[arg(
        long,
        value_name = "FEED",
        help = "File feed: the feed whose batches start runs"
    )]
    pub feed: Option<i64>,
    #[arg(
        long,
        value_name = "STATUS",
        value_parser = ["loaded", "failed"],
        help = "File feed: batch outcomes that start a run (repeatable; default loaded)"
    )]
    pub status: Vec<String>,
    #[arg(
        long,
        value_name = "WAREHOUSE.DATABASE.TABLE",
        help = "Table change: the lakehouse table to watch"
    )]
    pub table: Option<String>,
    #[arg(
        long,
        value_name = "OPERATION",
        value_parser = ["append", "overwrite", "delete", "replace"],
        help = "Table change: snapshot operations that start a run (repeatable; default append, overwrite, delete)"
    )]
    pub operation: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum FlowTriggersAction {
    #[command(about = "A flow's triggers with their next and last firing")]
    List { flow: i64 },
    #[command(
        about = "Add a trigger; a webhook's token is shown once",
        after_help = "Examples:\n  gz flows triggers add 12 --kind schedule --name nightly --cron \"0 2 * * *\" --time-zone Europe/London\n  \
                      gz flows triggers add 12 --kind webhook --name from-crm --out crm.token\n  \
                      gz flows triggers add 12 --kind file-feed --name on-orders --feed 4 --status loaded --status failed\n  \
                      gz flows triggers add 12 --kind table-change --name on-sales --table Lakehouse.sales.orders\n\
                      A switched-on trigger needs the live version to run as a Groundzero Flows connection."
    )]
    Add {
        flow: i64,
        #[arg(long, value_enum)]
        kind: FlowTriggerKind,
        #[arg(long, help = "Trigger name (1-100 characters)")]
        name: String,
        #[arg(long, help = "Add it switched off")]
        disabled: bool,
        #[command(flatten)]
        settings: FlowTriggerSettings,
        #[command(flatten)]
        secret: SecretOutArgs,
    },
    #[command(about = "Change a trigger's name, settings, or switch it on or off")]
    Update {
        flow: i64,
        trigger: i64,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, conflicts_with = "disable", help = "Switch it on")]
        enable: bool,
        #[arg(long, help = "Switch it off")]
        disable: bool,
        #[command(flatten)]
        settings: FlowTriggerSettings,
    },
    #[command(about = "Give a webhook a new token, shown once; the old one stops working")]
    RotateToken {
        flow: i64,
        trigger: i64,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
        #[command(flatten)]
        secret: SecretOutArgs,
    },
    #[command(about = "Delete a trigger; its runs keep their history")]
    Delete {
        flow: i64,
        trigger: i64,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(
        about = "Call a webhook as an outside system would, starting a real run",
        after_help = "The token is read from a file (or - for stdin), never from the command line."
    )]
    Fire {
        #[arg(
            long,
            value_name = "FILE",
            help = "File holding the webhook's token (- for stdin)"
        )]
        token_file: String,
        #[arg(
            long,
            value_name = "JSON|@FILE",
            help = "JSON object the run gets as trigger.body (at most 256 KB)"
        )]
        data: Option<String>,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FlowBackfillOrder {
    OldestFirst,
    NewestFirst,
}

#[derive(Subcommand, Debug)]
pub enum FlowBackfillsAction {
    #[command(about = "Backfills newest first, with their runs counted by state")]
    List { flow: i64 },
    #[command(
        about = "Run the flow for a schedule's past dates in a range, or for listed dates",
        after_help = "Examples:\n  gz flows backfills create 12 --trigger 3 --from 2026-11-01T00:00:00Z --to 2026-11-08T00:00:00Z\n  \
                      gz flows backfills create 12 --from 2026-11-01T00:00:00Z --to 2026-11-02T00:00:00Z \\\n      \
                      --date 2026-11-01T02:00:00Z --date 2026-11-02T02:00:00Z --max-at-once 2\n\
                      Times need a UTC offset. The version run needs a Run as connection."
    )]
    Create {
        flow: i64,
        #[arg(
            long,
            value_name = "TIME",
            help = "Range start, e.g. 2026-11-01T00:00:00Z"
        )]
        from: String,
        #[arg(long, value_name = "TIME", help = "Range end")]
        to: String,
        #[arg(
            long,
            value_name = "TRIGGER",
            help = "The schedule whose firings in the range to run"
        )]
        trigger: Option<i64>,
        #[arg(
            long,
            value_name = "TIME",
            help = "A logical date to run (repeatable; instead of a schedule)"
        )]
        date: Vec<String>,
        #[arg(long, help = "The version to run (default: the live one)")]
        version: Option<i64>,
        #[arg(long, value_enum, help = "Order of the dates (default oldest-first)")]
        order: Option<FlowBackfillOrder>,
        #[arg(
            long,
            value_name = "N",
            value_parser = clap::value_parser!(u32).range(1..=10),
            help = "Dates running at once (1-10, default 1)"
        )]
        max_at_once: Option<u32>,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(about = "Stop a backfill: no more dates start and its runs are cancelled")]
    Cancel {
        flow: i64,
        backfill: i64,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FeedFileState {
    Pending,
    Loading,
    Loaded,
    Skipped,
    Failed,
}

#[derive(Subcommand, Debug)]
pub enum FileFeedsAction {
    #[command(about = "Feeds you may see, with status, waiting files and arrival")]
    List {
        #[arg(
            long,
            value_name = "PROJECT",
            help = "Only feeds of this project (repeatable)"
        )]
        project: Vec<i64>,
    },
    #[command(about = "One feed: every setting, its loader job and the flows it starts")]
    Get { feed: i64 },
    #[command(about = "Write a commented feed file to create a feed from")]
    Init {
        #[arg(default_value = "feed.yaml")]
        path: String,
        #[arg(long, help = "Overwrite the file if it exists")]
        force: bool,
    },
    #[command(about = "Create a feed (and its loader ETL job) from a YAML or JSON file")]
    Create {
        #[arg(short, long, value_name = "FILE")]
        file: String,
    },
    #[command(about = "Change a feed's settings: a file of the fields to change, or flags")]
    Update {
        feed: i64,
        #[arg(
            short,
            long,
            value_name = "FILE",
            help = "YAML or JSON object of the fields to change"
        )]
        file: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, help = "Hand the feed to this user (needs All on it)")]
        owner: Option<String>,
        #[arg(
            long,
            value_name = "PATTERN",
            help = "File names to load, e.g. orders_*.csv"
        )]
        file_pattern: Option<String>,
        #[arg(
            long,
            value_name = "SECONDS",
            value_parser = clap::value_parser!(u32).range(60..=86400),
            help = "How often to look for new files (60-86400)"
        )]
        load_every: Option<u32>,
    },
    #[command(about = "Delete a feed with its file ledger and loader job")]
    Delete {
        feed: i64,
        #[arg(long, help = "Keep the loader ETL job")]
        keep_loader_job: bool,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(about = "Stop looking for files; a loading batch still finishes")]
    Pause { feed: i64 },
    #[command(about = "Look for files again now, also after a stop on a bad file")]
    Resume { feed: i64 },
    #[command(about = "Batches newest first (--limit per page, default 50, at most 500)")]
    Batches {
        feed: i64,
        #[arg(
            long,
            value_name = "BATCH",
            help = "The next page: batches before this one"
        )]
        before: Option<i64>,
        #[arg(
            long,
            value_name = "TIME",
            help = "Only batches with a file that arrived from this time"
        )]
        from: Option<String>,
        #[arg(long, value_name = "TIME", help = "…and before this time")]
        to: Option<String>,
    },
    #[command(
        about = "The file ledger in arrival order, with counts per state (--limit per page, default 100, at most 1000)"
    )]
    Files {
        feed: i64,
        #[arg(long, value_enum)]
        state: Option<FeedFileState>,
        #[arg(long, value_name = "BATCH")]
        batch: Option<i64>,
        #[arg(long, help = "Names containing this text (case ignored)")]
        search: Option<String>,
        #[arg(long, value_name = "TIME", help = "Arrived from this time")]
        from: Option<String>,
        #[arg(long, value_name = "TIME", help = "Arrived before this time")]
        to: Option<String>,
        #[arg(
            long,
            value_name = "FILE_ID",
            help = "The next page: files after this one"
        )]
        after: Option<i64>,
    },
    #[command(about = "Load failed or skipped files again in the next batch")]
    Replay {
        feed: i64,
        #[arg(
            long = "file-id",
            value_name = "FILE_ID",
            required_unless_present = "batch",
            conflicts_with = "batch",
            help = "A file to load again (repeatable)"
        )]
        file_ids: Vec<i64>,
        #[arg(
            long,
            value_name = "BATCH",
            help = "Every failed or skipped file of this batch"
        )]
        batch: Option<i64>,
        #[arg(long, short = 'y', help = "Don't ask for confirmation")]
        yes: bool,
    },
    #[command(about = "The feed's numbers and files per hour")]
    Health {
        feed: i64,
        #[arg(
            long,
            default_value_t = 24,
            value_parser = clap::value_parser!(u32).range(1..=336),
            help = "Hours to chart (1-336)"
        )]
        hours: u32,
    },
    #[command(about = "List a folder as you see it, marking files a pattern matches")]
    Preview {
        #[arg(long, help = "Storage connection (S3, Azure Blob or GCS)")]
        connection: String,
        #[arg(long, default_value = "")]
        folder: String,
        #[arg(
            long,
            default_value = "*",
            help = "File names to match, e.g. orders_*.csv"
        )]
        pattern: String,
        #[arg(long, help = "Also list every folder below it")]
        subfolders: bool,
        #[arg(
            long,
            help = "The feed being changed (needs Edit on it instead of Add)"
        )]
        feed: Option<i64>,
    },
    #[command(about = "Monthly cost of a feed per \"load every\" window")]
    Cost {
        #[arg(
            long,
            value_name = "SECONDS",
            value_parser = clap::value_parser!(u32).range(60..=86400),
            help = "Also price this \"load every\" window (60-86400 seconds)"
        )]
        window: Option<u32>,
        #[arg(long, help = "Files a day to assume (default: the feed's last 7 days)")]
        files_per_day: Option<f64>,
        #[arg(long, help = "The feed to estimate")]
        feed: Option<i64>,
    },
}

#[derive(Args, Debug)]
pub struct McpArgs {
    #[command(subcommand)]
    pub action: McpAction,
}

#[derive(Subcommand, Debug)]
pub enum McpAction {
    #[command(about = "Add the groundzero MCP server to an AI tool's config")]
    Setup {
        #[arg(value_enum)]
        client: McpClient,
    },
    #[command(about = "Print this site's MCP server URL")]
    Url,
    #[command(
        about = "Add an MCP server for gz code (a command, or an http/sse URL)",
        after_help = "Options go before the target: gz mcp add files --scope user -- npx -y @scope/server\n\
                      Remote: gz mcp add tracker -H \"X-Api-Key: ${TRACKER_KEY}\" https://tracker.example.com/mcp\n\
                      ${VAR} and ${VAR:-default} are filled from the environment when the server starts."
    )]
    Add(Box<McpAddArgs>),
    #[command(about = "Remove an MCP server added for gz code")]
    Remove {
        name: String,
        #[arg(
            long,
            value_enum,
            help = "The scope to remove it from (default: the only one that has it)"
        )]
        scope: Option<McpScope>,
    },
    #[command(about = "List gz code's MCP servers with their scope and status")]
    List,
    #[command(about = "One MCP server's settings (values masked) and status")]
    Get { name: String },
    #[command(about = "Sign in to a remote MCP server (opens the browser and prints the URL)")]
    Login {
        name: String,
        #[arg(long, help = "Only print the sign-in URL; don't open a browser")]
        no_browser: bool,
    },
    #[command(about = "Forget the sign-in for a remote MCP server")]
    Logout { name: String },
    #[command(about = "Approve (or --decline) a project MCP server from .mcp.json")]
    Approve {
        name: String,
        #[arg(long, help = "Keep it off instead")]
        decline: bool,
    },
}

#[derive(Args, Debug)]
pub struct McpAddArgs {
    /// Letters, digits, '_' and '-'.
    pub name: String,
    /// The command and its arguments (stdio), or the server URL (http, sse).
    #[arg(required = true, num_args = 1.., trailing_var_arg = true, allow_hyphen_values = true)]
    pub target: Vec<String>,
    #[arg(
        long,
        value_enum,
        default_value = "local",
        help = "user: every project; project: .mcp.json, shared; local: this project, private"
    )]
    pub scope: McpScope,
    #[arg(
        long,
        short = 't',
        value_enum,
        help = "Default: http for an http(s) URL, else stdio"
    )]
    pub transport: Option<McpTransport>,
    #[arg(
        long,
        short = 'e',
        value_name = "KEY=VALUE",
        help = "Environment for a stdio server"
    )]
    pub env: Vec<String>,
    #[arg(
        long = "header",
        short = 'H',
        value_name = "NAME: VALUE",
        help = "Header for a remote server"
    )]
    pub headers: Vec<String>,
    #[arg(long, value_name = "SECONDS", help = "Per request (1-600; default 60)")]
    pub request_timeout: Option<u64>,
    #[arg(long, value_name = "SECONDS", help = "For starting (default 120)")]
    pub startup_timeout: Option<u64>,
    #[arg(
        long,
        value_name = "CHARS",
        help = "Most characters of one tool result (default: gz's cap on any tool result)"
    )]
    pub max_output_chars: Option<usize>,
    #[arg(
        long,
        help = "OAuth client id registered by hand (default: dynamic registration)"
    )]
    pub client_id: Option<String>,
    #[arg(long, value_name = "SPACE-SEPARATED", help = "OAuth scopes to ask for")]
    pub oauth_scopes: Option<String>,
    #[arg(
        long,
        value_name = "PORT",
        help = "Fixed localhost port for the OAuth redirect"
    )]
    pub callback_port: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum McpScope {
    User,
    Project,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum McpTransport {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum McpClient {
    /// Claude Code (`claude mcp add`, or a project .mcp.json)
    Claude,
    /// Codex (`codex mcp add`, or ~/.codex/config.toml)
    Codex,
    /// Cursor (~/.cursor/mcp.json)
    Cursor,
    /// VS Code (.vscode/mcp.json in this folder)
    Vscode,
    /// Print every client's snippet without writing anything
    Print,
}

/// Where and how a job runs: shared by `gz jobs run` and `gz run`.
#[derive(Args, Debug, Clone)]
pub struct RunChoiceArgs {
    #[arg(long, help = "Compute size id or name (see `gz rte compute`)")]
    pub compute: i64,
    #[arg(
        long,
        help = "Runtime image, e.g. gz-rte-spark-pytorch:1.0.0 (see `gz rte list`)"
    )]
    pub rte: String,
    #[arg(long, help = "Override the job's minimum workers")]
    pub workers: Option<u32>,
    /// The ETL provider takes 1 to 1000 (utils/run_settings.py
    /// `spark_workers`, dataset_run_setup.py `SPARK_WORKER_LIMIT`).
    #[arg(
        long,
        value_parser = clap::value_parser!(u32).range(1..=1000),
        help = "Override the job's maximum workers, 1 to 1000 (Spark scales up to it)"
    )]
    pub max_workers: Option<u32>,
    #[arg(long, help = "Override the job's GPU size")]
    pub gpu: Option<u32>,
}

/// Waiting on a run started from the CLI; see `cmd::run_wait`.
#[derive(Args, Debug, Clone)]
pub struct WaitArgs {
    #[arg(
        long,
        help = "Wait for the run to end; the exit code says how it ended (see below)"
    )]
    pub wait: bool,
    #[arg(short, long, help = "Wait, and stream the run's logs until it ends")]
    pub follow: bool,
    #[arg(
        long,
        value_name = "DURATION",
        value_parser = crate::cmd::run_wait::parse_timeout,
        help = "Stop waiting after this long, e.g. 90s, 30m, 2h (implies --wait; the run keeps going). Not --timeout: that is the HTTP timeout of each request"
    )]
    pub wait_timeout: Option<std::time::Duration>,
    #[command(flatten)]
    pub notify: crate::notify::NotifyArgs,
}

#[derive(Args, Debug)]
pub struct RunArgs {
    #[arg(help = "Local Python file to run")]
    pub file: String,
    #[arg(long, help = "Project id or name (see `gz projects list`)")]
    pub project: i64,
    #[arg(
        long,
        help = "Job id or name to run it as (default: a scratch job gz-run-<file>)"
    )]
    pub job: Option<String>,
    #[command(flatten)]
    pub choice: RunChoiceArgs,
    #[command(flatten)]
    pub wait: WaitArgs,
    #[arg(
        long,
        short = 'y',
        help = "Don't ask before creating a job or replacing its code"
    )]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct SyncArgs {
    #[arg(default_value = ".", help = "Folder of job files (Python)")]
    pub dir: String,
    #[arg(long, help = "Project id or name (see `gz projects list`)")]
    pub project: i64,
    #[arg(long, help = "Download the project's job code into the folder instead")]
    pub pull: bool,
    #[arg(long, help = "Show what would change without changing anything")]
    pub dry_run: bool,
    #[arg(long, help = "Keep syncing whenever a file is saved (Ctrl+C to stop)")]
    pub watch: bool,
    #[arg(
        long,
        help = "Overwrite even when the other side changed since the last sync"
    )]
    pub force: bool,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "watch",
        help = "Sync only this file (path inside the folder, e.g. etl/clean_orders.py); repeatable"
    )]
    pub only: Vec<String>,
}

#[derive(Args, Debug, Default, Clone)]
pub struct CodeArgs {
    #[arg(
        help = "Ask once and exit (or @file); omit for an interactive session. With -o json|yaml \
                and no prompt, piped input is the prompt"
    )]
    pub prompt: Option<String>,
    #[arg(long, help = "Allow reading any file in this folder without asking")]
    pub yes_reads: bool,
    #[arg(
        long,
        help = "Auto mode: a review runs routine actions and blocks risky ones (one-shot runs too)"
    )]
    pub auto: bool,
    #[arg(
        long,
        short,
        help = "Continue this conversation (id from `gz chat list`)"
    )]
    pub conversation: Option<String>,
    #[arg(
        long = "continue",
        conflicts_with_all = ["conversation", "resume"],
        help = "Continue the last conversation started in this folder"
    )]
    pub continue_last: bool,
    #[arg(
        long,
        conflicts_with = "conversation",
        help = "Pick an earlier conversation to continue"
    )]
    pub resume: bool,
    #[arg(
        long,
        help = "Model: a Groundzero mode (e.g. opus) or one of your LLM connections; remembered"
    )]
    pub model: Option<String>,
    #[arg(
        long,
        help = "Reasoning effort for the model (low, medium, high, …); remembered"
    )]
    pub effort: Option<String>,
    #[arg(
        long,
        value_name = "TOKENS",
        help = "Summarize older messages once the conversation reaches this many tokens \
                (100k steps: 200k, 300k, … or `default`); remembered"
    )]
    pub auto_compact: Option<String>,
    #[arg(
        short = 'p',
        long = "print",
        help = "Run once without prompting and print the result: the prompt is the argument, or \
                standard input when piped. Actions nothing allows are refused (see --output-format)"
    )]
    pub print: bool,
    #[arg(
        long,
        value_enum,
        value_name = "FORMAT",
        help = "One-shot output: text (the final answer), json (one result object) or \
                stream-json (one JSON event per line); implies --print"
    )]
    pub output_format: Option<crate::cmd::code_headless::OutputKind>,
    #[arg(
        long,
        value_enum,
        value_name = "FORMAT",
        help = "stream-json: read user messages as JSON lines from standard input, one turn each \
                (needs --output-format stream-json)"
    )]
    pub input_format: Option<crate::cmd::code_headless::InputKind>,
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(1..),
        help = "Stop a one-shot run when a message would need more than N model turns \
                (each round of tool calls is a turn)"
    )]
    pub max_turns: Option<u32>,
    #[arg(
        long,
        value_name = "USD",
        help = "Stop a one-shot run before its next model turn once the cost reported so far \
                reaches this many US dollars"
    )]
    pub max_budget_usd: Option<f64>,
    #[arg(
        long,
        value_name = "LIST",
        help = "Client tools the model is offered, comma- or space-separated (e.g. read_file,search_files); \
                `none` for no local tools, `all` for every one"
    )]
    pub tools: Option<String>,
    #[arg(
        long,
        value_name = "TEXT",
        help = "Extra instructions for this run, sent as your own standing instructions"
    )]
    pub append_system_prompt: Option<String>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Like --append-system-prompt, read from a file (repeatable)"
    )]
    pub append_system_prompt_file: Vec<std::path::PathBuf>,
    #[arg(
        long,
        value_name = "PATH",
        help = "Open another folder too, as /add-dir does (repeatable)"
    )]
    pub add_dir: Vec<String>,
    #[arg(
        long,
        help = "Skip hooks, command files, skills, MCP servers, memories, instruction files, \
                diagnostics and the status-line command, for fast, reproducible runs"
    )]
    pub bare: bool,
    #[arg(
        long,
        value_name = "NAME",
        num_args = 0..=1,
        default_missing_value = "",
        help = "Work in a git worktree .gz/worktrees/NAME on branch gz/NAME, made from HEAD \
                (or reused); a name is made up when none is given"
    )]
    pub worktree: Option<String>,
    #[arg(
        long,
        help = "With --continue, --resume or -c: carry on in a copy of the conversation, \
                leaving the original as it was"
    )]
    pub fork_session: bool,
    #[arg(
        long,
        value_name = "MODE",
        conflicts_with = "auto",
        value_parser = clap::builder::PossibleValuesParser::new(crate::code_ui::approver::MODE_CHOICES),
        help = "Start in this permission mode: ask (default), accept-edits, plan, auto, or \
                dont-ask (refuse whatever no rule allows, for unattended runs)"
    )]
    pub permission_mode: Option<String>,
    #[arg(
        long = "allowed-tools",
        visible_alias = "allowedTools",
        value_name = "RULES",
        help = "Allow these without asking, this session: rules like \
                \"run_command(cargo test:*) edit(src/**)\" (comma or space separated; repeatable)"
    )]
    pub allowed_tools: Vec<String>,
    #[arg(
        long = "disallowed-tools",
        visible_alias = "disallowedTools",
        value_name = "RULES",
        help = "Refuse these without asking, this session (same rule syntax; repeatable)"
    )]
    pub disallowed_tools: Vec<String>,
    #[arg(
        long,
        help = "With --output-format stream-json: also write the answer's text as it streams, \
                as partial_assistant events"
    )]
    pub include_partial_messages: bool,
}

// ---------- configure / profile ----------

#[derive(Args, Debug)]
pub struct ConfigureArgs {
    #[arg(long, help = "Client name, e.g. dev (service URLs derive from this)")]
    pub client: Option<String>,
    #[arg(long, help = "Site / subdomain, e.g. acme")]
    pub site: Option<String>,
    #[arg(long, help = "Domain, e.g. groundzero.cloud")]
    pub domain: Option<String>,
    #[arg(long, help = "Override ALL derived URLs (local dev/stubs only)")]
    pub host: Option<String>,
    #[arg(long, help = "Override the derived OAuth server host")]
    pub auth_host: Option<String>,
    #[arg(
        long,
        value_name = "URL",
        help = "The web app's address when it isn't https://{site}.{client}.{domain}, e.g. a local dev server (http://dev.dev.local.localhost:3000); \"\" clears it"
    )]
    pub web_url: Option<String>,
    #[arg(
        long,
        value_name = "SERVICE=URL",
        help = "Per-service base URL for gateway services without derived URLs (repeatable)"
    )]
    pub service: Vec<String>,
    #[arg(long, help = "Clear all per-service URLs")]
    pub clear_services: bool,
    #[arg(
        long,
        value_name = "on|off",
        value_parser = crate::notify::parse_on_off,
        help = "Desktop notifications when a waited-on run, `gz jobs try` or `gz quality check` ends (--notify/--no-notify override it)"
    )]
    pub notify: Option<bool>,
    #[arg(long, help = "Only print what would change")]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct ProfileArgs {
    #[command(subcommand)]
    pub action: ProfileAction,
}

#[derive(Subcommand, Debug)]
pub enum ProfileAction {
    #[command(about = "List profiles")]
    List,
    #[command(about = "Show the active profile (token redacted)")]
    Show,
    #[command(about = "Switch the active profile")]
    Use { name: String },
    #[command(about = "Delete a profile")]
    Delete { name: String },
}

// ---------- auth ----------

#[derive(Args, Debug)]
pub struct AuthArgs {
    #[command(subcommand)]
    pub action: AuthAction,
}

#[derive(Subcommand, Debug)]
pub enum AuthAction {
    #[command(about = "Sign in with your Groundzero username, password, and MFA code")]
    Login {
        #[arg(
            long,
            help = "Store a platform API key (sk_…) for automation instead; read from a prompt or stdin"
        )]
        api_key: bool,
        #[arg(long, help = "Username or email (prompted if missing)")]
        username: Option<String>,
        #[arg(
            long,
            help = "Read the password from stdin instead of prompting; an invited user's new password follows on the next two lines"
        )]
        password_stdin: bool,
        #[arg(
            long,
            value_name = "CODE",
            help = "Authenticator code (prompted if needed)"
        )]
        mfa_code: Option<String>,
    },
    #[command(
        about = "Change your own password (you stay signed in)",
        long_about = "Change your own password. gz checks your current password with a fresh sign-in (and your authenticator code, if MFA is on), then asks Cognito to change it. You stay signed in with the new session's tokens.\n\nThe new password needs at least 12 characters, with an upper-case letter, a lower-case letter, a number and a symbol. Passwords are read from a hidden prompt, or from stdin with --password-stdin; never from the command line."
    )]
    Password {
        #[arg(
            long,
            help = "Read the passwords from stdin: the current one, then the new one twice, one per line"
        )]
        password_stdin: bool,
        #[arg(
            long,
            value_name = "CODE",
            help = "Authenticator code, if your account uses MFA (prompted if needed)"
        )]
        mfa_code: Option<String>,
    },
    #[command(about = "Show sign-in status (token redacted)")]
    Status,
    #[command(about = "Sign out: revoke the session and clear it locally")]
    Logout {
        #[arg(long, help = "Clear locally without revoking server-side")]
        local_only: bool,
    },
    #[command(about = "Get an MCP token for AI tools (browser sign-in); prints it")]
    McpToken {
        #[arg(long, help = "Request write scope as well as read")]
        write: bool,
        #[arg(long, help = "Print the authorize URL instead of opening a browser")]
        no_open: bool,
        #[arg(
            long,
            default_value = "0",
            help = "Loopback callback port (0 = random)"
        )]
        port: u16,
    },
}

// ---------- warehouse ----------

#[derive(Args, Debug)]
pub struct WarehouseArgs {
    #[command(subcommand)]
    pub action: WarehouseAction,
}

#[derive(Subcommand, Debug)]
pub enum WarehouseAction {
    #[command(about = "List warehouses")]
    List,
    #[command(about = "Create a warehouse")]
    Create {
        #[arg(long, help = "Warehouse name")]
        name: String,
        #[arg(long, help = "S3 bucket that stores the warehouse")]
        bucket: String,
        #[arg(long)]
        description: Option<String>,
    },
    #[command(about = "Delete a warehouse (id or name)")]
    Delete { id: String },
    #[command(about = "Update a warehouse description")]
    Describe {
        id: String,
        #[arg(long)]
        description: String,
    },
    #[command(about = "List namespaces in a warehouse")]
    Namespaces { warehouse: String },
    #[command(about = "Show client name")]
    Client,
    #[command(about = "Show account id")]
    Account,
}

// ---------- sql ----------

#[derive(Args, Debug)]
pub struct UsageArgs {
    #[command(subcommand)]
    pub action: Option<UsageAction>,
    #[command(flatten)]
    pub report: crate::cmd::usage_report::ReportArgs,
}

#[derive(Subcommand, Debug)]
pub enum UsageAction {
    #[command(
        about = "Your Groundzero budget, gz code's spend on this machine today and this month, and your caps"
    )]
    Budget,
    #[command(
        about = "Compute used and money spent by jobs, dataset refreshes and runs; top spenders; compute left running"
    )]
    Compute(crate::cmd::usage_compute::ComputeArgs),
    #[command(
        about = "Every saved agent's runs, tokens and cost per model (default: the last 30 days)"
    )]
    AgentModels(crate::cmd::usage_report::RangeArgs),
    #[command(
        about = "Agent usage across the site: totals, or by model, source or user (site administrators)"
    )]
    Agents(crate::cmd::usage_report::SiteAgentsArgs),
    #[command(about = "Your own agent usage: totals, by model or source, or your records")]
    MyAgents(crate::cmd::usage_report::MyAgentsArgs),
    #[command(about = "Every agent run and test on the site, newest first (site administrators)")]
    AgentRecords(crate::cmd::usage_report::AgentRecordsArgs),
    #[command(about = "Save one agent's metrics for a date range as a JSON file")]
    AgentExport(crate::cmd::usage_report::AgentExportArgs),
}

#[derive(Args, Debug)]
#[command(about = "SQL on the lakehouse: an interactive shell with no subcommand")]
pub struct SqlArgs {
    #[command(subcommand)]
    pub action: Option<SqlAction>,
    #[command(flatten)]
    pub shell: ShellArgs,
    #[command(flatten)]
    pub workers: WorkerArgs,
    #[command(flatten)]
    pub scan: ScanArgs,
}

/// The most a query may scan before `gz sql` refuses it; it applies to
/// `run`, `submit`, `run-file` and SQL piped into `gz sql`.
#[derive(Args, Debug, Clone, Default)]
pub struct ScanArgs {
    #[arg(
        long,
        global = true,
        value_name = "SIZE",
        help = "Refuse a query estimated to scan more than this (e.g. 10GB), or `off`; default: the profile's sql_max_scan"
    )]
    pub max_scan: Option<String>,
}

/// Where `gz sql`'s shell and scripts run.
#[derive(Args, Debug, Clone, Default)]
pub struct ShellArgs {
    #[arg(long, help = "Warehouse name or id (remembered for next time)")]
    pub warehouse: Option<String>,
    #[arg(long, help = "Compute size name or id, e.g. small (remembered)")]
    pub compute: Option<String>,
    #[arg(
        long,
        help = "Leave the session running on exit; the next gz sql reuses it"
    )]
    pub keep_session: bool,
}

/// How many workers a session `gz sql` starts may use.
#[derive(Args, Debug, Clone, Copy, Default)]
pub struct WorkerArgs {
    #[arg(
        long,
        value_name = "N",
        help = "Workers a new session starts with (default 2, as in the web editor; at most --max-workers)"
    )]
    pub min_workers: Option<u32>,
    #[arg(
        long,
        value_name = "N",
        help = "Most workers a new session may scale to, 1 to 1000 (default 100, as in the web editor)"
    )]
    pub max_workers: Option<u32>,
}

#[derive(Subcommand, Debug)]
pub enum SqlAction {
    #[command(about = "Interactive SQL shell (same as bare `gz sql` in a terminal)")]
    Shell {
        #[command(flatten)]
        shell: ShellArgs,
        #[command(flatten)]
        workers: WorkerArgs,
    },
    #[command(about = "Run every statement in a .sql file and print the results")]
    RunFile {
        file: String,
        #[command(flatten)]
        shell: ShellArgs,
        #[command(flatten)]
        workers: WorkerArgs,
    },
    #[command(about = "Run a SQL query (connectionConfig via --data)")]
    Run {
        #[arg(long, help = "SQL text (or @file.sql)")]
        sql: Option<String>,
        #[arg(long, help = "Wait for output")]
        wait: bool,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Submit a query on a running session")]
    Submit {
        #[arg(long, help = "SQL text (or @file.sql)")]
        sql: String,
        #[arg(long, help = "Session id (from `gz sql start-session`)")]
        session: String,
        #[arg(long, help = "Warehouse name the query runs against")]
        warehouse: String,
        #[arg(long, help = "Rows per result page")]
        page_size: Option<u32>,
        #[arg(long = "async", help = "Return immediately; poll with `gz sql status`")]
        background: bool,
    },
    #[command(about = "Status of a submitted query")]
    Status { session: String, execution: String },
    #[command(about = "Cancel a running query")]
    Cancel { session: String, execution: String },
    #[command(about = "Fetch a page of a finished query's results")]
    Results {
        session: String,
        execution: String,
        #[arg(long, help = "Warehouse name the query ran against")]
        warehouse: String,
        #[arg(long, default_value = "1")]
        page: u32,
        #[arg(long, default_value = "100")]
        page_size: u32,
    },
    #[command(about = "Session state: Starting, Running, Stopping, Stopped")]
    SessionState { session: String },
    #[command(about = "Export a finished query's full result (download links, valid 1h)")]
    Export {
        session: String,
        execution: String,
        #[arg(long, help = "Warehouse name the query ran against")]
        warehouse: String,
        #[arg(long, value_parser = ["csv", "parquet"], default_value = "csv")]
        format: String,
        #[arg(long, value_name = "DIR", help = "Download the files into this folder")]
        out: Option<String>,
    },
    #[command(about = "Show where each statement of a script starts and ends")]
    Split {
        #[arg(help = "SQL text (or @file.sql)")]
        sql: String,
    },
    #[command(about = "Show query execution time")]
    QueryTime {
        session_id: String,
        execution_id: String,
    },
    #[command(
        about = "Start a lakehouse session (waits until its Spark pod is ready)",
        after_help = "Examples:\n  gz sql start-session --warehouse Sales --compute small\n  \
gz sql start-session --warehouse Sales --compute small --min-workers 4 --max-workers 20\n\n\
Worker counts not given are the web editor's: 2 to start with, scaling to at most 100. \
The provider accepts a maximum of 1 to 1000, and a session never starts above its maximum. \
`--data` adds raw body fields (connectionConfig, socketConnectionId); flags win over it."
    )]
    StartSession {
        #[arg(long, help = "Warehouse name or id the session works on")]
        warehouse: Option<String>,
        #[arg(long, help = "Compute size name or id, e.g. small")]
        compute: Option<String>,
        #[arg(
            long,
            value_name = "N",
            help = "Workers the session starts with (default 2)"
        )]
        min_workers: Option<u32>,
        #[arg(
            long,
            value_name = "N",
            help = "Most workers the session may scale to, 1 to 1000 (default 100)"
        )]
        max_workers: Option<u32>,
        #[arg(
            long,
            value_name = "JSON|@FILE|@-",
            help = "Raw body fields merged in (e.g. connectionConfig); the flags above win"
        )]
        data: Option<String>,
    },
    #[command(about = "Stop the session `gz sql` left running (or the one given)")]
    Stop {
        #[arg(help = "Session id (default: the one gz sql kept for this profile)")]
        session: Option<String>,
    },
    #[command(about = "Stop a lakehouse session (raw body)")]
    StopSession {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Check session status")]
    SessionStatus { session_id: String },
    #[command(about = "Shut down the session backend")]
    Shutdown {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Authorize a query or table action")]
    Authorize {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Execute a v1 SQL statement")]
    Statement {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Manage saved queries")]
    Saved {
        #[command(subcommand)]
        action: SavedQueryAction,
    },
    #[command(about = "Test a lakehouse connection")]
    TestConnection {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(
        about = "How much data a query will scan, before it runs (nothing runs)",
        after_help = "Planned from table metadata with the query's filters where the lakehouse \
supports it, else an upper bound: every table it reads, whole. Shown as data only: \
Groundzero has no price for a lakehouse query."
    )]
    Estimate {
        #[arg(help = "SQL text (or @file.sql); a script is estimated statement by statement")]
        sql: String,
        #[arg(long, help = "Warehouse name (default: the one `gz sql` remembers)")]
        warehouse: Option<String>,
    },
    #[command(about = "Show or set the profile's scan limit for gz sql (e.g. 10GB, or off)")]
    MaxScan {
        #[arg(value_name = "SIZE|off")]
        size: Option<String>,
    },
    #[command(
        about = "Your statements on a warehouse, newest first (from its audit log)",
        after_help = "Each row shows when it ran, the statement, how it ended, how long it took, \
the rows it returned and the rows it read. A page holds 100 statements unless --page-size says \
otherwise; when there are older ones, gz prints the command for the next page.\n\n\
Examples:\n  gz sql history Sales\n  gz sql history Sales --lookback-days 30 --page-size 50\n  \
gz sql history Sales --user alice     (site admins only)\n  gz -o json sql history Sales"
    )]
    History {
        #[arg(help = "Warehouse name")]
        warehouse: String,
        #[arg(
            long,
            value_name = "N",
            help = "Statements per page, 1 to 500 (default 100)"
        )]
        page_size: Option<u32>,
        #[arg(
            long,
            value_name = "CURSOR",
            help = "Start after this point: the cursor gz printed for the next page"
        )]
        cursor: Option<String>,
        #[arg(
            long,
            value_name = "DAYS",
            help = "How many days back to look, up to 3650; 0 looks back without limit (default 7)"
        )]
        lookback_days: Option<u32>,
        #[arg(
            long,
            value_name = "NAME",
            help = "Read another user's history (site admins only)"
        )]
        user: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SavedQueryAction {
    #[command(about = "List saved queries")]
    List,
    #[command(about = "Get a saved query (id or name)")]
    Get { id: i64 },
    #[command(about = "Save a query")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a saved query (name, warehouseId, warehouseName via --data)")]
    Update {
        id: i64,
        #[arg(
            long,
            help = "New SQL text (or @file.sql); required so the query isn't blanked"
        )]
        sql: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete a saved query")]
    Delete { id: i64 },
    #[command(about = "Rename a saved query")]
    Rename {
        id: i64,
        #[arg(long)]
        name: String,
    },
    #[command(about = "List saved queries for a warehouse")]
    ByWarehouse { id: i64 },
}

// ---------- table ----------

#[derive(Args, Debug)]
pub struct TableArgs {
    #[command(subcommand)]
    pub action: TableAction,
}

#[derive(Subcommand, Debug)]
pub enum TableBranchAction {
    #[command(
        about = "Start a branch at a snapshot, or a write branch a run can write to",
        long_about = crate::cmd::table_tools::args::BRANCH_CREATE_ABOUT
    )]
    Create(crate::cmd::table_tools::args::BranchCreateArgs),
    #[command(
        about = "Remove a branch; snapshots only it kept can then expire (asks first)",
        after_help = "Example:\n  gz table branch remove sales.orders backfill"
    )]
    Remove(crate::cmd::table_tools::args::RefNameArgs),
    #[command(
        about = "Move main to a write branch and remove the branch (asks first)",
        long_about = crate::cmd::table_tools::args::BRANCH_PUBLISH_ABOUT
    )]
    Publish(crate::cmd::table_tools::args::RefNameArgs),
}

#[derive(Subcommand, Debug)]
pub enum TableTagAction {
    #[command(
        about = "Name a snapshot so it is kept",
        long_about = crate::cmd::table_tools::args::TAG_CREATE_ABOUT
    )]
    Create(crate::cmd::table_tools::args::TagCreateArgs),
    #[command(
        about = "Remove a tag; its snapshot can then expire (asks first)",
        after_help = "Example:\n  gz table tag remove sales.orders month-end-close"
    )]
    Remove(crate::cmd::table_tools::args::RefNameArgs),
}

#[derive(Subcommand, Debug)]
pub enum TableMaintenanceAction {
    #[command(
        about = "Tables of a warehouse under scheduled maintenance, and how their last runs went",
        after_help = "Site admins only.\n\nExample:\n  gz table maintenance list --warehouse Lineage"
    )]
    List(crate::cmd::table_tools::args::WarehouseTarget),
    #[command(
        about = "Expire snapshots and compact a table on a schedule",
        long_about = crate::cmd::table_tools::args::MAINTENANCE_SET_ABOUT
    )]
    Set(crate::cmd::table_tools::args::MaintenanceSetArgs),
    #[command(
        about = "Take a table out of scheduled maintenance (asks first)",
        after_help = "The warehouse's run is removed with its last table. Site admins only.\n\nExample:\n  gz table maintenance remove sales.orders --yes"
    )]
    Remove(crate::cmd::table_tools::args::MaintenanceRemoveArgs),
    #[command(
        about = "Run the warehouse's maintenance now, for every scheduled table (asks first)",
        after_help = "Expires snapshots and starts up to 5 compactions (Spark sessions), as the nightly run does. Site admins only.\n\nExample:\n  gz table maintenance run --warehouse Lineage --yes"
    )]
    Run(crate::cmd::table_tools::args::MaintenanceRunArgs),
}

#[derive(Subcommand, Debug)]
pub enum TableAction {
    #[command(about = "Show schema of every namespace in a warehouse")]
    Schemas { warehouse: String },
    #[command(about = "Show schema of one namespace")]
    Namespace {
        warehouse: String,
        namespace: String,
    },
    #[command(about = "Describe one table")]
    Describe {
        warehouse: String,
        namespace: String,
        table: String,
    },
    #[command(about = "Show table properties")]
    Props {
        warehouse: String,
        namespace: String,
        table: String,
    },
    #[command(about = "Sample records from a table")]
    Sample {
        warehouse: String,
        namespace: String,
        table: String,
    },
    #[command(about = "Count tables in a namespace")]
    Count {
        warehouse: String,
        namespace: String,
    },
    #[command(about = "Database size on disk")]
    DbSize {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Export a database schema")]
    ExportSchema {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Import a database schema")]
    ImportSchema {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Connection schema for a named connection")]
    ConnectionSchema {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Set table description")]
    SetDescription {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Change table settings")]
    Settings {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Manage compaction")]
    Compact {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Configure storage optimization")]
    Optimize {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Expire old snapshots")]
    ExpireSnapshots {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Commit a catalog mutation")]
    Commit {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete a database (destructive)")]
    DeleteDb {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Audit logs for a warehouse")]
    AuditLogs {
        warehouse: String,
        #[arg(long, help = "Continue from a cursor returned earlier")]
        cursor: Option<String>,
        #[arg(long)]
        lookback_days: Option<u32>,
    },
    #[command(about = "Prune audit logs (defaults: older than 30 days, keep last 20)")]
    MaintainAuditLogs {
        warehouse: String,
        #[arg(long)]
        older_than_days: Option<u32>,
        #[arg(long)]
        retain_last: Option<u32>,
    },
    #[command(about = "Issue short-lived Iceberg credentials")]
    Credentials {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "A table's snapshots, newest first, with its branches and tags")]
    Versions(VersionsArgs),
    #[command(
        about = "Per-column statistics: nulls, distinct values, ranges, top values",
        long_about = PROFILE_ABOUT
    )]
    Profile(TableProfileArgs),
    #[command(
        about = "Move a table's main back to an earlier snapshot",
        long_about = ROLLBACK_ABOUT
    )]
    Rollback(TableRollbackArgs),
    #[command(
        about = "How a table is partitioned and sorted",
        long_about = crate::cmd::table_tools::args::LAYOUT_ABOUT
    )]
    Layout(crate::cmd::table_tools::args::TableTarget),
    #[command(
        about = "Add or remove partition fields",
        long_about = crate::cmd::table_tools::args::PARTITION_ABOUT
    )]
    Partition(crate::cmd::table_tools::args::PartitionArgs),
    #[command(
        about = "Replace the order rows are written in",
        long_about = crate::cmd::table_tools::args::SORT_ORDER_ABOUT
    )]
    SortOrder(crate::cmd::table_tools::args::SortOrderArgs),
    #[command(about = "Create, remove and publish a table's branches")]
    Branch {
        #[command(subcommand)]
        action: TableBranchAction,
    },
    #[command(about = "Create and remove a table's tags")]
    Tag {
        #[command(subcommand)]
        action: TableTagAction,
    },
    #[command(
        about = "Dropped tables you can restore",
        long_about = crate::cmd::table_tools::args::DROPPED_ABOUT
    )]
    Dropped(crate::cmd::table_tools::args::WarehouseTarget),
    #[command(
        about = "Bring back a dropped table under its old name",
        long_about = crate::cmd::table_tools::args::RESTORE_ABOUT
    )]
    Restore(crate::cmd::table_tools::args::RestoreArgs),
    #[command(about = "Scheduled snapshot expiry and compaction (site admins)")]
    Maintenance {
        #[command(subcommand)]
        action: TableMaintenanceAction,
    },
}

#[derive(Args, Debug)]
pub struct VersionsArgs {
    #[arg(help = "Table as database.table")]
    pub table: String,
    #[arg(
        long,
        help = "Warehouse name or id (default: the one `gz sql` remembers)"
    )]
    pub warehouse: Option<String>,
}

const PROFILE_ABOUT: &str = "Per-column statistics of a lakehouse table.

For every column: its type, how many values are null, about how many are \
distinct (an approximate count, within a few percent), min, max and mean for \
numbers, dates and timestamps, and the length range for text. --top N adds \
each column's N most common values.

The statistics come from one aggregate query on a SQL session (the one `gz sql` \
uses and reuses); a table wider than 40 columns is read in batches. Before \
anything runs, gz shows how much data the profile reads and refuses it when \
that is over --max-scan or the profile's sql_max_scan.

Examples:
  gz table profile GZWarehousePROD.DemoDB.ProductionMetrics
  gz table profile DemoDB.ProductionMetrics --warehouse GZWarehousePROD --top 5
  gz table profile sales.orders --columns amount,region --at 2026-09-16 -o json";

#[derive(Args, Debug)]
pub struct TableProfileArgs {
    #[arg(help = "Table as WAREHOUSE.DATABASE.TABLE, or DATABASE.TABLE with --warehouse")]
    pub table: String,
    #[arg(
        long,
        value_name = "COLUMNS",
        value_delimiter = ',',
        help = "Only these columns (comma-separated)"
    )]
    pub columns: Vec<String>,
    #[arg(long, value_name = "REF", help = format!("Profile the table as it was at {REF_HELP} (default: current)"))]
    pub at: Option<String>,
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(1..=50),
        help = "Also show each column's N most common values (1-50)"
    )]
    pub top: Option<u32>,
    #[command(flatten)]
    pub shell: ShellArgs,
    #[command(flatten)]
    pub scan: ScanArgs,
}

const ROLLBACK_ABOUT: &str = "Move a lakehouse table's main back to an earlier snapshot.

gz first shows what changes: the commits the rollback undoes and how the \
record and file counts move, from the table's history (--rows or --key also \
compares the rows on a SQL session, as `gz diff` does). It then asks before \
doing it, unless --yes.

The undone snapshots are kept, so a rollback can itself be undone (roll \
forward to the old current snapshot with --allow-non-ancestor) until they \
expire. A target outside main's own history (another branch, or a snapshot an \
earlier rollback left out) is refused unless --allow-non-ancestor is given, \
because main would also gain commits it never had.

A rollback needs what publishing a branch needs: AlterTable on the table, \
Update for the commits it undoes, and Insert or Update for any it brings in. \
The catalog audit and the table's commit history record who rolled back, \
from which snapshot to which.

Examples:
  gz table rollback GZWarehousePROD.DemoDB.orders --to previous
  gz table rollback sales.orders --warehouse Lineage --to 2026-09-16 --rows --key order_id
  gz table rollback sales.orders --to 5512873420917 --yes";

#[derive(Args, Debug)]
pub struct TableRollbackArgs {
    #[arg(help = "Table as WAREHOUSE.DATABASE.TABLE, or DATABASE.TABLE with --warehouse")]
    pub table: String,
    #[arg(long, value_name = "REF", help = format!("The snapshot main goes back to: {REF_HELP}"))]
    pub to: String,
    #[arg(long, help = "Allow a target that is not an earlier snapshot of main")]
    pub allow_non_ancestor: bool,
    #[arg(
        long,
        help = "Compare the rows themselves before asking (runs SQL on a session)"
    )]
    pub rows: bool,
    #[arg(
        long,
        value_name = "COLUMNS",
        value_delimiter = ',',
        help = "Columns that identify a row, to tell changed rows from added and removed ones (implies --rows)"
    )]
    pub key: Vec<String>,
    #[arg(
        long,
        value_name = "N",
        default_value = "5",
        value_parser = clap::value_parser!(u32).range(0..=100),
        help = "Sample rows shown for each kind of change with --rows (0 for none)"
    )]
    pub sample: u32,
    #[arg(long, short = 'y', help = "Roll back without asking")]
    pub yes: bool,
    #[command(flatten)]
    pub shell: ShellArgs,
}

// ---------- backup ----------

#[derive(Args, Debug)]
pub struct BackupArgs {
    #[command(subcommand)]
    pub action: BackupAction,
}

#[derive(Subcommand, Debug)]
pub enum BackupAction {
    #[command(about = "Back up a database now")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Restore a database from backup")]
    Restore {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Export a dataset")]
    Export {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List backups for a warehouse")]
    List { warehouse: String },
    #[command(about = "Delete a backup")]
    Delete { name: String },
    #[command(about = "Backup status for a warehouse")]
    Status { warehouse: String },
    #[command(about = "All backup statuses for a warehouse")]
    Statuses { warehouse: String },
    #[command(about = "Update a backup status record")]
    UpdateStatus {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Details of one backup")]
    Properties {
        warehouse: String,
        database: String,
        backup: String,
    },
    #[command(about = "Backup status by backup name")]
    StatusByName {
        #[arg(long)]
        backup_name: String,
    },
    #[command(about = "Mark stale backup statuses")]
    MarkStale {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List backup schedules")]
    Schedules {
        warehouse: String,
        database: Option<String>,
        #[arg(long, help = "Only schedules in this status")]
        status: Option<String>,
    },
    #[command(about = "Create a backup schedule")]
    Schedule {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete a backup schedule")]
    Unschedule {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Pause a schedule")]
    Pause {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Resume a schedule")]
    Resume {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Trigger a scheduled backup now")]
    Start {
        #[command(flatten)]
        body: BodyArgs,
    },
}

// ---------- govern ----------

#[derive(Args, Debug)]
pub struct GovernArgs {
    #[command(subcommand)]
    pub action: GovernAction,
}

/// Identifies one lakehouse table.
#[derive(Args, Debug, Clone)]
pub struct TableRef {
    #[arg(long)]
    pub warehouse: String,
    #[arg(long)]
    pub database: String,
    #[arg(long)]
    pub table: String,
}

#[derive(Subcommand, Debug)]
pub enum GovernAction {
    #[command(about = "Get the table data policy")]
    GetPolicy {
        #[command(flatten)]
        table: TableRef,
    },
    #[command(about = "Save the table data policy")]
    SetPolicy {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Disable the table data policy")]
    DeletePolicy {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Preview a policy against a user context")]
    PreviewPolicy {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Policy change history")]
    PolicyHistory {
        #[command(flatten)]
        table: TableRef,
    },
    #[command(about = "Roll back a policy version")]
    RollbackPolicy {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Get table permissions")]
    GetPermissions {
        #[command(flatten)]
        table: TableRef,
    },
    #[command(about = "Save table permissions")]
    SetPermissions {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Preview table permissions")]
    PreviewPermissions {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Table lineage graph")]
    Lineage {
        #[command(flatten)]
        table: TableRef,
        #[arg(long, value_parser = ["upstream", "downstream"], default_value = "upstream")]
        direction: String,
        #[arg(long, help = "Hops to follow (1-10)")]
        depth: Option<u32>,
    },
    #[command(about = "Tables whose policy blocks raw external access")]
    GovernedTables {
        warehouse: String,
    },
    ModelAccess(crate::cmd::model_access::ModelAccessArgs),
    Scan(crate::cmd::govern_scan::ScanArgs),
    Engines(crate::cmd::govern_engines::EnginesArgs),
    Classification(crate::cmd::govern_classification::ClassificationArgs),
}

// ---------- tags ----------

#[derive(Args, Debug)]
pub struct TagsArgs {
    #[command(subcommand)]
    pub action: TagsAction,
}

#[derive(Subcommand, Debug)]
pub enum TagsAction {
    #[command(about = "Column inventory for tagging")]
    Inventory {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List tags on a warehouse")]
    List { warehouse: String },
    #[command(about = "Tag a warehouse")]
    Tag {
        warehouse: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Remove a warehouse tag")]
    Untag { warehouse: String, key: String },
    #[command(about = "List tags on a table")]
    TableList {
        warehouse: String,
        namespace: String,
        table: String,
    },
    #[command(about = "Tag a table")]
    TableTag {
        warehouse: String,
        namespace: String,
        table: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Remove a table tag")]
    TableUntag {
        warehouse: String,
        namespace: String,
        table: String,
        key: String,
    },
    #[command(about = "List tags on a database")]
    DbList { warehouse: String, database: String },
    #[command(about = "Tag a database")]
    DbTag {
        warehouse: String,
        database: String,
        #[arg(
            long = "tag",
            value_name = "KEY=VALUE",
            required = true,
            help = "Repeatable"
        )]
        tags: Vec<String>,
    },
    #[command(about = "Remove a database tag")]
    DbUntag {
        warehouse: String,
        database: String,
        key: String,
    },
    #[command(about = "Tags on one column (columnId from `gz table describe`)")]
    ColumnList {
        warehouse: String,
        namespace: String,
        table: String,
        column_id: u64,
    },
    #[command(about = "Replace all tags on one column")]
    ColumnSet {
        warehouse: String,
        namespace: String,
        table: String,
        column_id: u64,
        #[arg(
            long = "tag",
            value_name = "KEY=VALUE",
            help = "Repeatable; none clears the tags"
        )]
        tags: Vec<String>,
        #[arg(
            long,
            help = "Version you read (default: read it now); guards against lost updates"
        )]
        version: Option<u64>,
    },
    #[command(about = "Reindex warehouse tags")]
    Reindex { warehouse: String },
    #[command(about = "Find tables by tag")]
    Search {
        warehouse: String,
        #[arg(long)]
        tag_key: String,
        #[arg(long)]
        tag_value: Option<String>,
        #[arg(long)]
        namespace: Option<String>,
        #[arg(long)]
        offset: Option<u32>,
    },
    #[command(about = "Get table retention")]
    Retention {
        warehouse: String,
        namespace: String,
        table: String,
    },
    #[command(about = "Set table retention")]
    SetRetention {
        warehouse: String,
        namespace: String,
        table: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Clear table retention")]
    ClearRetention {
        warehouse: String,
        namespace: String,
        table: String,
    },
}

// ---------- fs ----------

#[derive(Args, Debug)]
pub struct FsArgs {
    #[command(subcommand)]
    pub action: FsAction,
}

#[derive(Subcommand, Debug)]
pub enum FsAction {
    #[command(about = "List storage connections you can browse")]
    Connections,
    #[command(about = "List files under a prefix")]
    Ls {
        #[arg(long)]
        connection: String,
        #[arg(long, default_value = "")]
        prefix: String,
    },
    #[command(about = "List folders under a prefix")]
    Lsd {
        #[arg(long)]
        connection: String,
        #[arg(long, default_value = "")]
        prefix: String,
    },
    #[command(about = "List every file in a connection")]
    ListAll {
        #[arg(long)]
        connection: String,
    },
    #[command(
        about = "Download one file, or several as one zip",
        long_about = "Download one file, or several as one zip.\n\nOne --path saves that file (to --out, or its own name here). Several --path flags download a zip, as the web's Download on several files does (to --out, or <connection>.zip here). The zip names each file by its file name only, so two files with the same name in different folders cannot go in one zip; gz refuses those up front."
    )]
    Get {
        #[arg(long)]
        connection: String,
        #[arg(
            long = "path",
            required = true,
            value_name = "KEY",
            help = "File key, e.g. raw/2024/orders.csv; repeat for several files"
        )]
        paths: Vec<String>,
        #[arg(
            long,
            help = "Local destination (default: the file name, or <connection>.zip for several)"
        )]
        out: Option<String>,
    },
    #[command(
        about = "Upload files into a folder (keeps the local file names)",
        long_about = "Upload files into a folder of a storage connection; each keeps its local file name, so the key is <dir>/<file name>. Each file is sent on its own and reported on its own, so one refused file does not hide what happened to the others. A file already at that key is replaced, as in the web app."
    )]
    Put {
        #[arg(long)]
        connection: String,
        #[arg(long, default_value = "", help = "Destination folder, e.g. raw/2024")]
        dir: String,
        #[arg(required = true, help = "Local files to upload")]
        files: Vec<String>,
    },
    #[command(
        about = "Copy files within a storage connection or to another one",
        long_about = crate::cmd::datafs::TRANSFER_HELP
    )]
    Cp {
        #[command(flatten)]
        transfer: FsTransferArgs,
    },
    #[command(
        about = "Move files within a storage connection or to another one",
        long_about = crate::cmd::datafs::TRANSFER_HELP
    )]
    Mv {
        #[command(flatten)]
        transfer: FsTransferArgs,
    },
    #[command(about = "Create a folder")]
    Mkdir {
        #[arg(long)]
        connection: String,
        #[arg(long, help = "Folder path, e.g. raw/2024")]
        path: String,
    },
    #[command(about = "Delete files")]
    Rm {
        #[arg(long)]
        connection: String,
        #[arg(required = true, help = "File keys to delete")]
        keys: Vec<String>,
    },
    #[command(about = "Delete folders and everything in them")]
    Rmdir {
        #[arg(long)]
        connection: String,
        #[arg(required = true, help = "Folder paths to delete")]
        keys: Vec<String>,
    },
    #[command(about = "Custom RTE build status")]
    RteStatus,
    #[command(about = "Upload a custom RTE artifact")]
    RtePut {
        #[arg(help = "Local file to upload")]
        file: String,
        #[arg(long, help = "Base image repo, e.g. gz-rte-duckdb-sklearn")]
        base_repo: String,
        #[arg(long, help = "Tag for the new image")]
        tag: String,
    },
}

/// What a copy or move does with a file already at its target (the file
/// manager's `overwrite`, fileTransfers.py `Overwrite`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum FsOverwrite {
    /// Report the file as failed and leave the target alone.
    Fail,
    /// Leave the target alone and report the file as skipped.
    Skip,
    /// Replace the target.
    Replace,
}

impl FsOverwrite {
    pub fn as_str(self) -> &'static str {
        match self {
            FsOverwrite::Fail => "fail",
            FsOverwrite::Skip => "skip",
            FsOverwrite::Replace => "replace",
        }
    }
}

#[derive(Args, Debug)]
#[command(group(clap::ArgGroup::new("target").required(true).args(["to", "to_dir"])))]
pub struct FsTransferArgs {
    #[arg(long, help = "Connection the files are in")]
    pub connection: String,
    #[arg(
        long,
        value_name = "CONNECTION",
        help = "Connection to write to (default: the same one)"
    )]
    pub to_connection: Option<String>,
    #[arg(
        long,
        value_name = "KEY",
        help = "New key for a single file, e.g. archive/orders-2024.csv"
    )]
    pub to: Option<String>,
    #[arg(
        long,
        value_name = "DIR",
        help = "Folder to put the files in, keeping their names; \"\" for the top level"
    )]
    pub to_dir: Option<String>,
    #[arg(
        long,
        value_enum,
        default_value = "fail",
        help = "When a file is already at the target"
    )]
    pub overwrite: FsOverwrite,
    #[arg(
        required = true,
        value_name = "KEY",
        help = "File keys to copy or move"
    )]
    pub keys: Vec<String>,
    #[command(flatten)]
    pub confirm: Confirm,
}

// ---------- data ----------

#[derive(Args, Debug)]
pub struct DataArgs {
    #[command(subcommand)]
    pub action: DataAction,
}

#[derive(Subcommand, Debug)]
pub enum DataAction {
    #[command(about = "Get a connection schema")]
    Schema {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Get an Iceberg connection schema")]
    IcebergSchema {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Test a connection")]
    Test {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Read data")]
    Read {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Read an execution result")]
    Execution {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Policy fingerprint for a read")]
    Fingerprint {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "OData read")]
    OData {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "OData metadata")]
    ODataMeta {
        #[command(flatten)]
        body: BodyArgs,
    },
}

// ---------- jobs ----------

#[derive(Args, Debug)]
pub struct JobsArgs {
    #[command(subcommand)]
    pub action: JobsAction,
}

/// A `<PROJECT> <JOB>` pair's project, which a job name alone can stand without.
const PROJECT_OF_JOB_HELP: &str =
    "Project id or name; give the job alone to look for it in all your projects";

#[derive(Subcommand, Debug)]
pub enum JobsAction {
    #[command(about = "Submit an ETL job (full spec via --data); works with an API key")]
    #[command(after_help = crate::cmd::run_wait::EXIT_CODES_HELP)]
    Submit {
        #[command(flatten)]
        body: BodyArgs,
        #[command(flatten)]
        wait: WaitArgs,
    },
    #[command(
        about = "Run a saved job (like Run in the web app's job editor)",
        after_help = crate::cmd::run_wait::EXIT_CODES_HELP
    )]
    Run {
        #[arg(help = PROJECT_OF_JOB_HELP)]
        project: i64,
        #[arg(help = "Job id or name")]
        job: i64,
        #[command(flatten)]
        choice: RunChoiceArgs,
        #[command(flatten)]
        wait: WaitArgs,
        #[arg(
            long,
            conflicts_with_all = ["follow", "wait", "wait_timeout"],
            help = "Print the submit spec instead of running it (for `jobs submit --data` in CI)"
        )]
        spec_only: bool,
    },
    #[command(
        about = "Run a job's local code against branches of the tables it writes and show what changed"
    )]
    Try(crate::cmd::data_branch::TryArgs),
    #[command(about = "Publish a branch `gz jobs try` made: move each table's main to it")]
    Publish(crate::cmd::data_branch::PublishArgs),
    #[command(about = "Drop a branch `gz jobs try` made, leaving main as it is")]
    Discard(crate::cmd::data_branch::DiscardArgs),
    #[command(about = "Abort a running job session")]
    Abort {
        #[arg(long, help = "Session id of the run")]
        session: String,
        #[arg(long, help = "Execution (job identifier), if known")]
        execution: Option<String>,
        #[arg(long)]
        job_id: Option<i64>,
    },
    #[command(about = "Job status by job identifier")]
    Status {
        #[arg(long)]
        job: String,
    },
    #[command(about = "Show job logs (--follow streams until the run ends)")]
    Logs {
        #[arg(long, help = "Job identifier (32 hex chars)")]
        job: String,
        #[arg(long, help = "Resume from a cursor returned earlier")]
        cursor: Option<String>,
        #[arg(short, long, help = "Keep polling until the run finishes")]
        follow: bool,
    },
    #[command(about = "The active run of a job, if any")]
    CurrentRun { job_id: i64 },
    #[command(about = "Fetch EKS pod logs for a job")]
    EksLogs {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Submit a scheduled job")]
    Schedule {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Read ETL data")]
    Read {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Consumption metrics")]
    Metrics {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Consumption metrics for one execution")]
    ExecutionMetrics { execution: String },
    #[command(about = "Project-level metric aggregates")]
    ProjectMetrics,
    #[command(
        about = "A job's AI resource analysis over its runs in a period (--generate makes a new one)",
        after_help = INSIGHTS_HELP
    )]
    Insights {
        #[arg(help = "Job id or name")]
        job_id: i64,
        #[arg(
            long,
            value_name = "WHEN",
            help = "Period start, UTC (default: 30 days before --to)"
        )]
        from: Option<String>,
        #[arg(long, value_name = "WHEN", help = "Period end, UTC (default: now)")]
        to: Option<String>,
        #[arg(long, value_enum, help = "Only runs on this engine (default: both)")]
        provider: Option<crate::cmd::run_insights::InsightProvider>,
        #[arg(
            long,
            help = "Generate a new analysis now and wait for it (uses AI tokens)"
        )]
        generate: bool,
        #[arg(
            long,
            value_name = "SECS",
            default_value_t = 180,
            requires = "generate",
            help = "How long --generate waits"
        )]
        wait_secs: u64,
    },
    #[command(
        about = "One run's AI resource insight: summary, findings, recommendations (--generate makes it)",
        after_help = RUN_INSIGHT_HELP
    )]
    RunInsight {
        #[arg(help = "Run (execution) id, from `gz projects job-runs` or `gz usage compute`")]
        execution: String,
        #[arg(
            long,
            help = "Generate the insight now and wait for it (uses AI tokens)"
        )]
        generate: bool,
        #[arg(
            long,
            value_name = "SECS",
            default_value_t = 180,
            requires = "generate",
            help = "How long --generate waits"
        )]
        wait_secs: u64,
    },
    #[command(about = "Collect observability for an execution")]
    Collect {
        execution: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Lineage health")]
    LineageHealth,
    #[command(about = "Lineage for a job")]
    LineageJob { job_id: i64 },
    #[command(about = "Lineage for a dataset")]
    LineageDataset { dataset_id: i64 },
    #[command(about = "Lineage assets of a connection")]
    LineageAssets {
        #[arg(long, help = "Connection id or name")]
        connection: i64,
    },
    #[command(about = "Explore lineage: asset detail, impact, movement, versions, export")]
    Lineage {
        #[command(subcommand)]
        action: LineageAction,
    },
    #[command(about = "Ontology models")]
    Ontology {
        #[command(subcommand)]
        action: OntologyAction,
    },
    #[command(about = "External job submission status/logs")]
    External {
        #[command(subcommand)]
        action: ExternalAction,
    },
    #[command(
        about = "Fix the newest failed run with gz code: evidence, local code, a prepared task",
        long_about = FIX_ABOUT
    )]
    Fix(FixArgs),
    #[command(
        about = "Two finished runs side by side: status, times, capacity, rows, tables, Spark metrics, code",
        long_about = COMPARE_ABOUT
    )]
    Compare {
        #[arg(help = "First run id (see `gz projects job-runs <project> <job>`)")]
        first: String,
        #[arg(help = "Second run id")]
        second: String,
    },
    #[command(
        about = "Run a job once per hour, day or month between two dates, handing each run its slice",
        long_about = BACKFILL_ABOUT
    )]
    Backfill(BackfillArgs),
}

const INSIGHTS_HELP: &str = "\
Reads the job's saved analysis for the period. --generate asks for a new one \
over the runs in it and waits until it is saved; the same input gives the \
saved one back without new AI spend. Times take a UTC date or time \
(2026-11-01, 2026-11-01T08:00) or an instant with a zone.

Examples:
  gz jobs insights 3013
  gz jobs insights 3013 --from 2026-11-01 --to 2026-12-01 --provider spark --generate";

const RUN_INSIGHT_HELP: &str = "\
Reads the insight saved for the run. --generate asks gz-chat for one over the \
run's collected telemetry and waits for it; a run whose telemetry was not \
collected yet is refused (collect it with `gz jobs collect <run>`).

Examples:
  gz jobs run-insight 41f09d410c0843ff9d74342fd795f33b
  gz jobs run-insight 41f09d410c0843ff9d74342fd795f33b --generate";

const COMPARE_ABOUT: &str = "\
Two finished runs side by side: status, start, end and duration; requested
CPU and memory; rows and bytes read and written; the tables each read and
wrote (from lineage); the `===== JOB METRICS =====` block a Spark run prints;
and the job version and code hash each ran.

Runs still going are refused. The platform keeps no per-run copy of the
job's config, has no API that returns a version's code, and returns no run's
compute, runtime image or worker count; the output says so.";

const BACKFILL_ABOUT: &str = "\
Run a saved job once per hour, day or month from --from to --to (both
included), up to --concurrency at a time.

Each run gets its slice through a placeholder in the job's code: write
`run_date = $RUN_DATE` (and `$RUN_DATE_END` for the next slice's start) and
the run executes `run_date = '2026-11-01'`. --param renames it. Formats:
--step day 2026-11-01, --step hour 2026-11-01T05:00, --step month 2026-11.

A state file per backfill (under the gz config folder, in backfills/)
records each slice's run, so running the same command again skips slices
that succeeded and picks up runs still going; --retry runs failed slices
again. Ctrl-C stops waiting, not the runs.

Exit codes: 0 every slice succeeded, 1 gz could not start a run, 2 a slice
failed or was aborted, 130 Ctrl-C.";

#[derive(Args, Debug)]
pub struct BackfillArgs {
    #[arg(help = PROJECT_OF_JOB_HELP)]
    pub project: i64,
    #[arg(help = "Job id or name")]
    pub job: i64,
    #[arg(long, help = "First slice, e.g. 2026-11-01")]
    pub from: String,
    #[arg(long, help = "Last slice, included")]
    pub to: String,
    #[arg(long, value_enum, default_value = "day", help = "Length of each slice")]
    pub step: crate::cmd::jobs_backfill::Step,
    #[command(flatten)]
    pub choice: RunChoiceArgs,
    #[arg(
        long,
        default_value = "RUN_DATE",
        help = "Placeholder the job reads its slice from ($NAME, and $NAME_END)"
    )]
    pub param: String,
    #[arg(long, default_value_t = 1, help = "Runs going at once")]
    pub concurrency: usize,
    #[arg(long, help = "Run slices that failed or were aborted last time again")]
    pub retry: bool,
    #[arg(
        long,
        help = "List the slices and what would happen to each; run nothing"
    )]
    pub dry_run: bool,
    #[arg(long, short = 'y', help = "Don't ask before starting the runs")]
    pub yes: bool,
}

#[derive(Subcommand, Debug)]
pub enum OntologyAction {
    #[command(about = "List ontology models")]
    List,
    #[command(about = "Get an ontology model")]
    Get { id: i64 },
    #[command(about = "Delete an ontology model")]
    Delete { id: i64 },
    #[command(about = "Model usage")]
    Usage { id: i64 },
    #[command(about = "Calculate models")]
    Calculate {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List model releases")]
    Releases { id: i64 },
    #[command(about = "Create a model release")]
    Release {
        id: i64,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Record citation events")]
    Citations {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Resolve ontology context")]
    Resolve {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Create a model definition")]
    Define {
        id: i64,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Patch a model definition")]
    PatchDefinition {
        id: i64,
        definition: i64,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Batch-patch model definitions")]
    PatchDefinitions {
        id: i64,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Read a model release")]
    ReadRelease { id: i64, release: String },
    #[command(about = "How the model has drifted from its sources")]
    Drift { id: i64 },
    #[command(about = "Past imports into a model")]
    Imports { id: i64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LineageExportFormat {
    Json,
    Csv,
    Openlineage,
}

#[derive(Subcommand, Debug)]
pub enum LineageAction {
    #[command(about = "One asset with its upstream and downstream neighbours")]
    Asset {
        id: u64,
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=5), help = "Hops each way (0-5)")]
        depth: Option<u8>,
        #[arg(long, help = "Lineage as of this run")]
        run: Option<u64>,
    },
    #[command(
        about = "How data moved into and out of an asset: each hop, the job or dataset that made it, and its proof",
        after_help = "Evidence: runtime (seen in a run), code (compiled from the job's code) or saved (a chart's or dashboard's config).\n\nExample:\n  gz jobs lineage movement 3601"
    )]
    Movement {
        #[arg(help = "Lineage asset id, or an asset name")]
        id: u64,
    },
    #[command(about = "What breaks downstream if this asset changes")]
    Impact {
        id: u64,
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=5), help = "Hops (1-5)")]
        depth: Option<u8>,
    },
    #[command(
        about = "Schema versions of an asset: columns added, removed and changed, and the run that saw each",
        after_help = "--limit sets the page size (1-100, default 20).\n\nExamples:\n  gz jobs lineage versions 3601\n  gz jobs lineage versions 3601 --offset 20\n  gz jobs lineage versions 3601 --all -o json"
    )]
    Versions {
        #[arg(help = "Lineage asset id, or an asset name")]
        id: u64,
        #[arg(
            long,
            default_value_t = 0,
            help = "Versions to skip (for the next page)"
        )]
        offset: u64,
        #[arg(long, conflicts_with = "offset", help = "Read every version")]
        all: bool,
    },
    #[command(about = "Connections that have lineage")]
    Connections,
    #[command(
        about = "Draw an asset's upstream and downstream as a tree or graph",
        long_about = LINEAGE_GRAPH_ABOUT
    )]
    Graph(LineageGraphArgs),
    #[command(about = "Export lineage edges (or OpenLineage events)")]
    Export {
        #[arg(long, value_parser = ["table", "column"], default_value = "table")]
        kind: String,
        #[arg(long, value_enum, default_value = "json")]
        format: LineageExportFormat,
        #[arg(long, help = "Only this connection (id or name)")]
        connection: Option<u64>,
        #[arg(long)]
        offset: Option<u64>,
    },
}

const LINEAGE_GRAPH_ABOUT: &str = "Draw an asset's upstream and downstream lineage.

The asset is a lineage asset id (`gz jobs lineage export` lists them) or a \
name such as home_health_rcm.gold_fact_payment_transactions, looked up on every \
connection that has lineage. Each edge names the jobs or datasets that move the \
data. Dashboards reading a dataset in the graph show under it.

A node already drawn elsewhere is shown once and marked (see above); a path \
that comes back to itself is marked as a cycle. A node with more neighbours \
than --fan-out shows the first ones and a count of the rest by type.

--format mermaid or dot prints the same graph for a Markdown page or Graphviz.

Examples:
  gz jobs lineage graph 3601
  gz jobs lineage graph home_health_rcm.gold_kpi_snapshot --upstream --depth 3
  gz jobs lineage graph 3601 --format mermaid";

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum LineageGraphFormat {
    Text,
    Mermaid,
    Dot,
}

#[derive(Args, Debug)]
pub struct LineageGraphArgs {
    #[arg(help = "Lineage asset id, or an asset name")]
    pub asset: String,
    #[arg(
        long,
        default_value = "2",
        value_parser = clap::value_parser!(u8).range(1..=5),
        help = "Hops to follow each way (1-5)"
    )]
    pub depth: u8,
    #[arg(
        long,
        conflicts_with = "downstream",
        help = "Only what feeds the asset"
    )]
    pub upstream: bool,
    #[arg(long, help = "Only what the asset feeds")]
    pub downstream: bool,
    #[arg(long, value_enum, default_value = "text")]
    pub format: LineageGraphFormat,
    #[arg(
        long,
        value_name = "N",
        default_value = "10",
        value_parser = clap::value_parser!(u32).range(1..),
        help = "Most neighbours drawn per node before the rest are counted"
    )]
    pub fan_out: u32,
}

impl LineageExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            LineageExportFormat::Json => "json",
            LineageExportFormat::Csv => "csv",
            LineageExportFormat::Openlineage => "openlineage",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum ExternalAction {
    #[command(about = "Submit an external job")]
    Submit {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "External job status")]
    Status {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "External job logs")]
    Logs {
        #[command(flatten)]
        body: BodyArgs,
    },
}

// ---------- notebooks ----------

#[derive(Args, Debug)]
pub struct NotebooksArgs {
    #[command(subcommand)]
    pub action: NotebooksAction,
}

#[derive(Subcommand, Debug)]
pub enum NotebooksAction {
    #[command(about = "List notebooks in a project")]
    List { project_id: i64 },
    #[command(about = "Create a notebook")]
    Create {
        #[arg(long)]
        project_id: i64,
        #[arg(long)]
        name: String,
        #[arg(long)]
        template: Option<String>,
    },
    #[command(about = "Publish notebook content (PUT)")]
    Update {
        project_id: i64,
        notebook_id: i64,
        #[arg(long)]
        path: String,
    },
    #[command(about = "Patch notebook metadata")]
    Patch {
        notebook_id: i64,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete a notebook")]
    Delete { project_id: i64, notebook_id: i64 },
    #[command(about = "Check a notebook name exists")]
    Exists { project_id: i64, name: String },
    #[command(about = "Start a notebook server")]
    Start {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Stop a notebook server")]
    Stop {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List running notebooks")]
    Running {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Publish a notebook")]
    Publish {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List published notebooks")]
    Published,
    #[command(about = "Get a published notebook")]
    GetPublished { name: String },
    #[command(about = "Unpublish a notebook")]
    Unpublish { notebook_id: i64, name: String },
    #[command(
        about = "Run a saved notebook to the end on its own pod, with parameters",
        after_help = crate::cmd::notebook_runs::RUN_EXIT_HELP
    )]
    Run(crate::cmd::notebook_runs::NotebookRunArgs),
    #[command(about = "How a notebook run is going: status, cells done, outputs, error")]
    RunStatus {
        #[arg(help = "Project id or name")]
        project_id: i64,
        #[arg(help = "Notebook id or name")]
        notebook_id: i64,
        #[arg(help = "The runId `gz notebooks run` printed")]
        run_id: String,
        #[arg(
            long,
            help = "Wait for the run to end; the exit code says how it ended"
        )]
        wait: bool,
    },
    #[command(about = "Stop a notebook run (what ran so far is kept)")]
    RunStop {
        #[arg(help = "Project id or name")]
        project_id: i64,
        #[arg(help = "Notebook id or name")]
        notebook_id: i64,
        #[arg(help = "The runId `gz notebooks run` printed")]
        run_id: String,
        #[arg(long, short = 'y', help = "Do not ask for confirmation")]
        yes: bool,
    },
}

// ---------- models ----------

#[derive(Args, Debug)]
pub struct ModelsArgs {
    #[command(subcommand)]
    pub action: ModelsAction,
}

#[derive(Subcommand, Debug)]
pub enum ModelsAction {
    #[command(about = "Start MLflow")]
    Start {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Stop MLflow")]
    Stop {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List models")]
    List {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List all models")]
    ListAll,
    #[command(about = "List all experiments")]
    Experiments,
    #[command(about = "Publish a model")]
    Publish {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List published models")]
    Published,
    #[command(about = "Import a model")]
    Import {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Unpublish a model")]
    Unpublish { id: i64, name: String },
    #[command(about = "Running MLflow pods")]
    Running,
    #[command(about = "Delete a model from a project")]
    Delete {
        project: i64,
        #[arg(help = "Model name")]
        name: String,
    },
}

// ---------- agents ----------

#[derive(Args, Debug)]
pub struct AgentsArgs {
    #[command(subcommand)]
    pub action: AgentsAction,
}

/// A reviewer's answer to a paused tool call (agent builder
/// `InterventionResponse`: `approved` or `denied`, `remember: session`).
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolDecision {
    /// Approve the call once.
    Approve,
    /// Approve the call, and the tool for the rest of the session.
    ApproveSession,
    /// Deny the call.
    Deny,
}

/// How a team's members work together (agent builder `AgentTeamSpec.mode`).
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamMode {
    /// A coordinator delegates parts of the request to members and combines their answers.
    Orchestrator,
    /// Members hand the conversation to each other, starting with the entry member.
    Swarm,
}

impl TeamMode {
    pub fn as_str(self) -> &'static str {
        match self {
            TeamMode::Orchestrator => "orchestrator",
            TeamMode::Swarm => "swarm",
        }
    }
}

/// Team run limits (agent builder `TeamLimitsSpec`): at most 300 handoffs
/// and member runs, and a timeout from 30 seconds to 7 days.
#[derive(Args, Debug, Clone, Default)]
pub struct TeamLimitArgs {
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(1..=300),
        help = "Swarm only: how many times members may hand off in one run (1-300; default 300)"
    )]
    pub max_handoffs: Option<u32>,
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(1..=300),
        help = "How many member runs one team run may start (1-300; default 300)"
    )]
    pub max_steps: Option<u32>,
    #[arg(
        long,
        value_name = "SECONDS",
        value_parser = clap::value_parser!(u32).range(30..=604_800),
        conflicts_with = "no_timeout",
        help = "Stop a team run after this long (30-604800 seconds); default: no limit of its own"
    )]
    pub timeout_seconds: Option<u32>,
    #[arg(long, help = "Remove the team's own time limit")]
    pub no_timeout: bool,
}

#[derive(Args, Debug)]
pub struct AgentTeamArgs {
    #[command(subcommand)]
    pub action: AgentTeamAction,
}

#[derive(Subcommand, Debug)]
pub enum AgentTeamAction {
    #[command(
        about = "Create a team agent in a project",
        long_about = "Create a team agent in a project as a draft. Each --member is \
                      AGENT:ALIAS[:DESCRIPTION]: the agent (id or name), the short name the team \
                      calls it by (lowercase letters, digits and _, starting with a letter, up to \
                      40), and when the team should use it.\n\n\
                      Example:\n  \
                      gz agents team create --project Sales --name invoice_team --mode orchestrator \\\n    \
                      --model <MODEL_ID> --instructions @brief.md \\\n    \
                      --member invoice_reader:reader:'Reads invoice PDFs' --member ledger:ledger"
    )]
    Create {
        #[arg(long, help = "Project id or name")]
        project: u64,
        #[arg(
            long,
            help = "Team name: a letter, then letters, digits, _ or - (up to 100)"
        )]
        name: String,
        #[arg(long, value_enum)]
        mode: TeamMode,
        #[arg(
            long = "member",
            value_name = "AGENT:ALIAS[:DESCRIPTION]",
            required = true,
            help = "A member agent; repeatable"
        )]
        members: Vec<String>,
        #[arg(
            long,
            value_name = "TEXT|@FILE",
            help = "What the team does and how it should use its members (or @file)"
        )]
        instructions: String,
        #[arg(long, help = "When people should use this team (up to 500 characters)")]
        description: Option<String>,
        #[arg(
            long,
            help = "Model of the orchestrator (required for an orchestrator; a swarm's members use their own). List: gz agents models"
        )]
        model: Option<String>,
        #[arg(
            long,
            value_name = "ALIAS",
            help = "Swarm only: the member that starts (default: the first member)"
        )]
        entry: Option<String>,
        #[command(flatten)]
        limits: TeamLimitArgs,
    },
    #[command(about = "Show a team's mode, entry member, limits and members")]
    Show { id: String },
    #[command(about = "Add a member to a team")]
    AddMember {
        id: String,
        #[arg(help = "The agent to add (id or name)")]
        agent: String,
        #[arg(
            long,
            help = "Short name the team calls it by; lowercase, digits and _"
        )]
        alias: String,
        #[arg(long, help = "When the team should use it (up to 500 characters)")]
        description: Option<String>,
    },
    #[command(about = "Remove a member from a team")]
    RemoveMember {
        id: String,
        #[arg(help = "Alias or agent id of the member")]
        member: String,
    },
    #[command(about = "Switch a team between orchestrator and swarm")]
    SetMode {
        id: String,
        #[arg(value_enum)]
        mode: TeamMode,
        #[arg(
            long,
            value_name = "ALIAS",
            help = "Swarm only: the member that starts (default: the current entry, else the first member)"
        )]
        entry: Option<String>,
    },
    #[command(about = "Choose which member starts a swarm")]
    SetEntry {
        id: String,
        #[arg(help = "Alias of the member")]
        alias: String,
    },
    #[command(about = "Set a team's run limits; limits not given keep their value")]
    SetLimits {
        id: String,
        #[command(flatten)]
        limits: TeamLimitArgs,
    },
}

#[derive(Subcommand, Debug)]
pub enum AgentsAction {
    #[command(about = "List agents")]
    List {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Get an agent")]
    Get { id: String },
    #[command(about = "Create an agent")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update an agent")]
    Update {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete an agent")]
    Delete { id: String },
    #[command(about = "Test an agent without saving")]
    Test {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List agent runs")]
    Runs {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Get a run, with the child runs its sub-agents started")]
    Run { id: String, run: String },
    #[command(about = "List an agent's sub-agents (agents it can call as tools)")]
    SubAgents { id: String },
    #[command(about = "Let an agent call another agent as a tool (call_<alias>)")]
    AddSubAgent {
        id: String,
        #[arg(help = "The agent to call")]
        child: String,
        #[arg(long, help = "Short name; the tool becomes call_<alias>")]
        alias: String,
        #[arg(long, help = "When the parent should use it")]
        description: Option<String>,
    },
    #[command(about = "Stop an agent calling a sub-agent")]
    RemoveSubAgent {
        id: String,
        #[arg(help = "Alias or agent id of the sub-agent")]
        alias: String,
    },
    #[command(
        about = "Team agents: an orchestrator over members, or a swarm of members",
        long_about = "Team agents are agents made of other agents. An orchestrator reads the \
                      request, delegates parts to members and combines their answers; in a swarm \
                      the members hand the conversation to each other, starting with the entry \
                      member. A team is tested, published and invoked like any agent."
    )]
    Team(AgentTeamArgs),
    #[command(about = "Stream a run's events until it finishes")]
    Events { id: String, run: String },
    #[command(about = "Cancel a run")]
    Cancel { id: String, run: String },
    #[command(about = "Run observability")]
    Observability { id: String, run: String },
    #[command(about = "Ask an agent and stream its answer")]
    Invoke {
        id: String,
        #[arg(help = "Message (or @file)")]
        message: String,
        #[arg(
            long,
            help = "Run the unpublished draft (what the builder's preview uses)"
        )]
        draft: bool,
        #[arg(long, help = "Continue an existing session")]
        session: Option<String>,
        #[arg(
            long = "file",
            value_name = "PATH",
            help = "Attach a file for the run to read (repeatable, up to 10): PDF, PNG, JPEG, GIF \
                    or WebP up to 20 MiB, ETL XML (.xml, .item, .dtsx) up to 32 MiB. The agent \
                    needs a document connection, and you need Modify on it"
        )]
        files: Vec<std::path::PathBuf>,
    },
    #[command(about = "Resume a run")]
    Resume {
        id: String,
        run: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List sessions")]
    Sessions { id: String },
    #[command(about = "Session messages")]
    Messages { id: String, session: String },
    #[command(about = "Approval history of an agent")]
    Approvals { id: String },
    #[command(
        about = "Tool calls waiting for your decision, across every agent",
        long_about = "Tool calls waiting for your decision, across every agent you may answer for: \
                      your own runs, and runs of agents you hold Approve on. Calls a sub-agent or \
                      team member asked for are listed under the run that started it, with the \
                      member's alias in the askedBy column.\n\n\
                      Answer one with `gz agents answer <RUN> approve|approve-session|deny`."
    )]
    Inbox,
    #[command(
        about = "Approve or deny a run's paused tool calls, then let it continue",
        long_about = "Approve or deny the tool calls a paused run waits on (see `gz agents inbox`), \
                      then let the run continue and print its answer.\n\n\
                      Every paused call of the run is answered in one go. DECISION applies to each \
                      call not named by --approve, --approve-session or --deny; those take an \
                      interrupt id or a tool name (or alias/tool for a member's call) from the inbox.\n\n\
                      approve-session also lets later calls of that tool in the same session run \
                      without asking. The server allows it only on API runs of a published agent, \
                      and never for destructive tools; the inbox's session column says where.\n\n\
                      Examples:\n  \
                      gz agents answer 6f1c… approve\n  \
                      gz agents answer 6f1c… deny --approve read_dataset\n  \
                      gz agents answer 6f1c… --approve-session billing/run_query --deny delete_dataset"
    )]
    Answer {
        #[arg(help = "Run id, as `gz agents inbox` shows it")]
        run: String,
        #[arg(
            value_enum,
            help = "Answer for every paused call not named by a flag below"
        )]
        decision: Option<ToolDecision>,
        #[arg(
            long,
            value_name = "CALL",
            help = "Approve this call once (interrupt id, tool, or alias/tool); repeatable"
        )]
        approve: Vec<String>,
        #[arg(
            long,
            value_name = "CALL",
            help = "Approve this call and the tool for the rest of the session; repeatable"
        )]
        approve_session: Vec<String>,
        #[arg(long, value_name = "CALL", help = "Deny this call; repeatable")]
        deny: Vec<String>,
    },
    #[command(about = "Publish an approved agent")]
    Publish { id: String },
    #[command(about = "All approval requests")]
    ApprovalRequests {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Decide an approval request")]
    Decide {
        approval: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List publications")]
    Publications,
    #[command(about = "Agent quota")]
    Quota { id: String },
    #[command(about = "Set agent quota")]
    SetQuota {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Agent tags")]
    Tags { id: String },
    #[command(about = "Tag an agent")]
    Tag {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List tools")]
    Tools,
    #[command(about = "List models")]
    Models,
    #[command(about = "Agent metrics")]
    Metrics {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Metrics for one agent")]
    AgentMetrics { id: String },
    #[command(about = "Agent metrics over time")]
    Timeseries {
        #[arg(long, help = "Start, ISO 8601, e.g. 2026-11-01T00:00:00Z")]
        from: String,
        #[arg(long, help = "End, ISO 8601")]
        to: String,
        #[arg(long, value_parser = ["hour", "day", "week"], default_value = "day")]
        bucket: String,
    },
    #[command(about = "Submit the current version for admin approval")]
    SubmitApproval {
        id: String,
        #[arg(long, help = "Note for the reviewer")]
        comment: Option<String>,
    },
    #[command(about = "Agents published to the company catalog")]
    Catalog {
        #[arg(long)]
        offset: Option<u32>,
    },
    #[command(about = "Install a catalog agent into a project")]
    ImportPublication {
        publication: String,
        #[arg(long, help = "Target project id or name")]
        project: u64,
        #[arg(long, value_parser = ["fail", "replace", "keep_both"], default_value = "fail", help = "If an agent with that name exists")]
        on_conflict: String,
        #[arg(long, help = "Install under this name")]
        name: Option<String>,
        #[arg(
            long,
            help = "Install an agent whose sub-agents or team members live on its source site without them"
        )]
        accept_delegation_removal: bool,
    },
    #[command(
        about = "Withdraw an agent from the company catalog",
        long_about = "Withdraw an agent from the company catalog so no site can install it again. \
                      Agents already installed from it keep working, and its stored artifact is \
                      kept. Needs catalog administrator access."
    )]
    WithdrawPublication {
        #[arg(help = "Catalog publication id (a UUID, from `gz agents catalog`)")]
        publication: String,
        #[arg(long, help = "Do not ask for confirmation")]
        yes: bool,
    },
    #[command(
        about = "Download a published agent's portable artifact to a file",
        long_about = "Download a published agent's portable artifact (JSON) to a file and check \
                      it against the server's SHA-256 checksum.\n\n\
                      A number is a publication of this site (the id `gz agents publications` \
                      lists); a UUID is a company catalog entry (`gz agents catalog`, needs \
                      catalog administrator access)."
    )]
    DownloadPublication {
        #[arg(help = "Site publication id (number) or catalog publication id (UUID)")]
        publication: String,
        #[arg(
            long,
            value_name = "PATH",
            help = "File to write, or a folder to save it in under the server's file name"
        )]
        out: std::path::PathBuf,
        #[arg(long, help = "Replace the file if it already exists")]
        force: bool,
    },
    #[command(about = "Governance checks of a run")]
    RunGovernance { id: String, run: String },
    #[command(about = "Token, cost, and latency metrics of a run")]
    RunMetrics { id: String, run: String },
    #[command(about = "Quality evaluations of a run")]
    Evaluations { id: String, run: String },
    #[command(about = "Feedback left on a run")]
    Feedback { id: String, run: String },
    #[command(about = "Audit trail of an agent")]
    Audit {
        id: String,
        #[arg(long, help = "Only this run")]
        run: Option<String>,
    },
    #[command(about = "Remove an agent's spending limit")]
    ClearQuota { id: String },
    #[command(about = "Remove a tag from an agent")]
    Untag { id: String, key: String },
    #[command(about = "Alert rules on failures or spend, their email, and governance alert email")]
    Alerts {
        #[command(subcommand)]
        action: AgentAlertsAction,
    },
    #[command(about = "Saved versions of an agent: list, show, diff and restore")]
    Versions {
        #[command(subcommand)]
        action: AgentVersionsAction,
    },
    #[command(
        about = "Copy an agent into a new draft that needs its own approval",
        long_about = "Copy an agent into a new draft that needs its own approval. \
Approvals, client tokens and the spending limit stay with the original."
    )]
    Clone {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            long,
            help = "Name of the copy: a letter, then letters, digits, _ or -"
        )]
        name: String,
        #[arg(long, help = "Description of the copy (default: the original's)")]
        description: Option<String>,
        #[arg(
            long = "from-version",
            value_name = "VERSION",
            value_parser = clap::value_parser!(u32).range(1..),
            help = "Copy this saved version instead of the current draft"
        )]
        from_version: Option<u32>,
        #[arg(
            long = "tag",
            value_name = "KEY=VALUE",
            help = "Tag the copy (repeatable); added to the original's tags"
        )]
        tags: Vec<String>,
        #[arg(
            long = "new-id",
            value_name = "UUID",
            help = "Id for the copy, so a retried clone can't make two (default: a new one)"
        )]
        new_id: Option<String>,
    },
    #[command(about = "Starter templates a new agent can begin from")]
    Templates {
        #[command(subcommand)]
        action: AgentTemplatesAction,
    },
    #[command(
        about = "Suggest instructions for an agent from a goal, a draft, or both",
        long_about = "Suggest instructions for an agent from a goal, existing instructions, or \
both. The model call is charged to you; nothing is saved. Apply the suggestion with \
`gz agents update`."
    )]
    AssistInstructions {
        #[arg(
            long,
            value_name = "TEXT|@FILE|@-",
            required_unless_present = "instructions",
            help = "What the agent should do (or @file, @- for stdin)"
        )]
        goal: Option<String>,
        #[arg(
            long,
            value_name = "TEXT|@FILE|@-",
            help = "Instructions to improve (or @file, @- for stdin)"
        )]
        instructions: Option<String>,
        #[arg(
            long = "tool",
            value_name = "NAME",
            help = "A tool the agent has, so the suggestion can use it (repeatable; see `gz agents tools`)"
        )]
        tools: Vec<String>,
    },
    #[command(
        about = "Run the draft on one message with every state-changing tool simulated",
        long_about = "Run the draft on one message. Tools that would change anything are \
validated but never executed; read-only tools run for real. Model usage is charged. \
Teams can't be dry-run."
    )]
    DryRun {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(help = "Message (or @file, @- for stdin)")]
        message: String,
    },
    #[command(
        about = "Run a recorded run's input again, as a dry run unless --for-real",
        long_about = "Run a recorded run's input again. By default it is a dry run on the \
version that served the run: state-changing tools are validated, never executed. Model \
usage is charged."
    )]
    Replay {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(help = "Run id, from `gz agents runs`")]
        run: String,
        #[arg(
            long,
            help = "Replay on the current draft instead of the run's version"
        )]
        current_draft: bool,
        #[arg(
            long,
            help = "Execute tools for real; this repeats whatever the original run changed"
        )]
        for_real: bool,
        #[arg(long, help = "Don't ask before a --for-real replay")]
        yes: bool,
    },
    #[command(about = "Turn an agent's legacy external access token on or off")]
    ExternalAccess {
        #[command(subcommand)]
        action: ExternalAccessAction,
    },
    #[command(about = "Customer-bound tokens that let outside clients call an agent")]
    ClientTokens {
        #[command(subcommand)]
        action: ClientTokensAction,
    },
    #[command(about = "Flows whose live version or draft has a step that uses this agent")]
    Flows { id: String },
}

// ---------- chat ----------

#[derive(Args, Debug)]
pub struct ChatArgs {
    #[command(subcommand)]
    pub action: ChatAction,
}

#[derive(Subcommand, Debug)]
pub enum ChatAction {
    #[command(about = "Ask Groundzero AI and stream the answer")]
    Ask {
        #[arg(help = "Your question (or @file)")]
        prompt: String,
        #[arg(
            long,
            short,
            help = "Continue this conversation (id from `gz chat list`)"
        )]
        conversation: Option<String>,
        #[arg(long, help = "Title for a new conversation")]
        title: Option<String>,
        #[command(flatten)]
        composer: crate::cmd::chat_compose::ComposerArgs,
    },
    #[command(
        about = "Models you can ask with `gz chat ask --model`, their reasoning efforts and the site's default"
    )]
    Models,
    #[command(about = "List your conversations", alias = "conversations")]
    List {
        #[arg(long, help = "Match titles and messages")]
        search: Option<String>,
        #[arg(
            long,
            value_parser = CONVERSATION_ENTITY_TYPES,
            requires = "entity_id",
            help = "Only the assistant chats of one page: the kind of thing it shows"
        )]
        entity_type: Option<String>,
        #[arg(
            long,
            requires = "entity_type",
            help = "Id of that job, dataset, query or notebook"
        )]
        entity_id: Option<String>,
    },
    #[command(about = "Show a conversation", alias = "conversation")]
    Show { id: String },
    #[command(
        about = "Delete one or more conversations",
        alias = "delete-conversation"
    )]
    Delete {
        #[arg(required = true, num_args = 1..=100)]
        ids: Vec<String>,
    },
    #[command(about = "Copy a conversation (optionally up to one message) into a new one")]
    Fork {
        id: String,
        #[arg(long, help = "Copy history through the message at this timestamp")]
        through: Option<String>,
        #[arg(long, requires = "through", help = "Stop just before that message")]
        exclude_selected: bool,
        #[arg(long, help = "Name of the new conversation")]
        name: Option<String>,
    },
    #[command(about = "Redirect a reply that is still running")]
    Steer {
        run: String,
        #[arg(help = "What the assistant should do instead (or @file)")]
        message: String,
    },
    #[command(about = "Status of a chat run")]
    Status { run: String },
    #[command(about = "Tool actions you've approved ahead of time")]
    Grants {
        #[arg(long, help = "Also list grants for this conversation")]
        conversation: Option<String>,
    },
    #[command(about = "Withdraw a standing approval so the tool asks again")]
    Revoke {
        #[arg(help = "Tool name, as shown by `gz chat grants`")]
        tool: String,
        #[arg(long, value_enum, default_value = "always")]
        scope: GrantScope,
        #[arg(long, required_if_eq("scope", "conversation"))]
        conversation: Option<String>,
    },
    #[command(about = "Models and features available to you")]
    Capabilities,
    #[command(about = "Rename a conversation")]
    Rename { id: String, name: String },
    #[command(about = "Approve or deny a paused tool action, then keep streaming")]
    Approve {
        run: String,
        #[arg(long, help = "Interrupt id from the paused run")]
        interrupt: String,
        #[arg(long, help = "Deny instead of approve")]
        deny: bool,
        #[arg(
            long,
            value_enum,
            default_value = "once",
            help = "Remember the approval: once, for this chat, or always"
        )]
        remember: Remember,
    },
    #[command(about = "Start a chat run with a raw body (advanced)")]
    Run {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Budget status")]
    Budget,
    #[command(about = "Chat metrics")]
    Metrics,
    #[command(about = "Upload a document for chat")]
    Upload {
        #[arg(help = "Local file to upload")]
        file: String,
    },
    #[command(about = "Cancel a chat run")]
    Cancel { run: String },
    #[command(about = "Stop the active reply in a conversation")]
    Stop { conversation: String },
    #[command(about = "Send feedback on a reply")]
    Feedback {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Improve a prompt before sending it")]
    Enhance { prompt: String },
    #[command(about = "Diagnose ETL job logs with chat and stream the answer")]
    AnalyseLogs {
        #[arg(
            long,
            value_name = "TEXT|@FILE|@-",
            help = "The job logs (or @file, @- for stdin)"
        )]
        logs: Option<String>,
        #[arg(
            long,
            value_name = "JSON|@FILE|@-",
            help = "More of the request: connectorType, connectorMethod, jobCode, jobConfig, jobMetadata (or logs)"
        )]
        data: Option<String>,
    },
    #[command(about = "AI insight on a data asset's lineage, as the lineage page shows")]
    Lineage {
        #[arg(
            help = "Lineage asset id, as in the lineage page's address",
            value_parser = clap::value_parser!(u64).range(1..)
        )]
        asset: u64,
    },
}

/// Page kinds a scoped assistant chat can belong to (gz-chat-eks
/// infrastructure/conversation_scope.py `ConversationScopeType`).
pub const CONVERSATION_ENTITY_TYPES: [&str; 4] =
    ["etlJob", "dataset", "lakehouseQuery", "notebook"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GrantScope {
    Conversation,
    Always,
}

/// How long `gz chat approve` remembers an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Remember {
    Once,
    Chat,
    Always,
}

impl Remember {
    pub fn decision(self) -> crate::assistant::Decision {
        use crate::assistant::Decision;
        match self {
            Remember::Once => Decision::AllowOnce,
            Remember::Chat => Decision::AllowChat,
            Remember::Always => Decision::AllowAlways,
        }
    }
}

impl GrantScope {
    pub fn as_str(self) -> &'static str {
        match self {
            GrantScope::Conversation => "conversation",
            GrantScope::Always => "always",
        }
    }
}

// ---------- logs ----------

#[derive(Args, Debug)]
pub struct LogsArgs {
    #[command(subcommand)]
    pub action: LogsAction,
}

// ---------- agent alerts, versions, templates and external access ----------

/// What an agent alert rule watches (agent builder lifecycle_schemas.py
/// `AgentAlertRuleCreate.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum AlertKind {
    /// The share of runs that failed in the window.
    RunFailures,
    /// US dollars spent in the window.
    Spend,
}

impl AlertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AlertKind::RunFailures => "run_failures",
            AlertKind::Spend => "spend",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum AgentAlertsAction {
    #[command(about = "List an agent's alert rules")]
    List {
        #[arg(help = "Agent id or name")]
        id: String,
    },
    #[command(
        about = "Add an alert rule",
        long_about = "Add an alert rule. A fired alert goes to the agent's webhooks subscribed \
to its event (alert.run_failures or alert.spend) and, with --email-to, by email."
    )]
    Create {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(long, value_enum, help = "What to watch")]
        kind: AlertKind,
        #[command(flatten)]
        limits: AlertLimitArgs,
        #[command(flatten)]
        email: AlertEmailArgs,
    },
    #[command(about = "Change an alert rule; options left out keep their value")]
    Edit {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(help = "Rule id, from `gz agents alerts list`")]
        rule: String,
        #[command(flatten)]
        limits: AlertLimitEditArgs,
        #[arg(long, conflicts_with = "disable", help = "Turn the rule on")]
        enable: bool,
        #[arg(long, help = "Turn the rule off")]
        disable: bool,
        #[command(flatten)]
        email: AlertEmailEditArgs,
    },
    #[command(about = "Delete an alert rule")]
    Delete {
        #[arg(help = "Agent id or name")]
        id: String,
        rule: String,
        #[arg(long, help = "Don't ask first")]
        yes: bool,
    },
    #[command(
        about = "Send a test of an alert's email to yourself only",
        long_about = "Check an alert's email settings and send one test email to you only, \
as the recipients would get it. Nothing is saved."
    )]
    TestEmail {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            long = "email-to",
            value_name = "ADDRESS|USER",
            required = true,
            help = "A recipient the alert would go to: an address or a Groundzero user name (repeatable)"
        )]
        to: Vec<String>,
        #[arg(
            long = "email-cc",
            value_name = "ADDRESS|USER",
            help = "A recipient copied (repeatable)"
        )]
        cc: Vec<String>,
        #[arg(
            long = "email-from",
            value_name = "ADDRESS",
            required = true,
            help = "Verified sender address (see `gz agents alerts senders`)"
        )]
        from: String,
    },
    #[command(about = "Verified sender addresses and domains alert email may come from")]
    Senders {
        #[arg(help = "Agent id or name")]
        id: String,
    },
    #[command(about = "Who governance alert emails come from and who is copied")]
    GovernanceEmail {
        #[arg(help = "Agent id or name")]
        id: String,
    },
    #[command(
        about = "Change governance alert email; options left out keep their value",
        long_about = "Change governance alert email. The agent's accountable owner (from its \
governance profile) receives it; --email-cc adds copies. Options left out keep their value."
    )]
    SetGovernanceEmail {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(long, conflicts_with = "off", help = "Send governance alert emails")]
        on: bool,
        #[arg(long, help = "Stop sending governance alert emails")]
        off: bool,
        #[arg(
            long = "email-cc",
            value_name = "ADDRESS|USER",
            conflicts_with = "no_cc",
            help = "Copy this recipient (repeatable; replaces the current copies)"
        )]
        cc: Vec<String>,
        #[arg(long, help = "Copy no one")]
        no_cc: bool,
        #[arg(
            long = "email-from",
            value_name = "ADDRESS",
            conflicts_with = "clear_email_from",
            help = "Verified sender address (see `gz agents alerts senders`)"
        )]
        from: Option<String>,
        #[arg(long, help = "Remove the sender (only while emails are off)")]
        clear_email_from: bool,
    },
}

/// Bounds of a new alert rule (agent builder `AgentAlertRuleCreate`).
#[derive(Args, Debug)]
pub struct AlertLimitArgs {
    #[arg(
        long,
        value_name = "NUMBER",
        help = "run-failures: a rate, 0.05 or 5% (at most 100%); spend: US dollars"
    )]
    pub threshold: String,
    #[arg(
        long,
        value_name = "MINUTES",
        default_value_t = 60,
        value_parser = clap::value_parser!(u32).range(5..=10080),
        help = "How far back each check looks (5 to 10080)"
    )]
    pub window_minutes: u32,
    #[arg(
        long,
        default_value_t = 5,
        value_parser = clap::value_parser!(u32).range(1..=100_000),
        help = "Runs needed in the window before a failure rate counts"
    )]
    pub min_runs: u32,
    #[arg(
        long,
        value_name = "MINUTES",
        default_value_t = 60,
        value_parser = clap::value_parser!(u32).range(5..=10080),
        help = "Quiet time after the rule fires (5 to 10080)"
    )]
    pub cooldown_minutes: u32,
}

/// [`AlertLimitArgs`] for an edit: each one optional.
#[derive(Args, Debug)]
pub struct AlertLimitEditArgs {
    #[arg(
        long,
        value_name = "NUMBER",
        help = "run-failures: a rate, 0.05 or 5% (at most 100%); spend: US dollars"
    )]
    pub threshold: Option<String>,
    #[arg(
        long,
        value_name = "MINUTES",
        value_parser = clap::value_parser!(u32).range(5..=10080),
        help = "How far back each check looks (5 to 10080)"
    )]
    pub window_minutes: Option<u32>,
    #[arg(
        long,
        value_parser = clap::value_parser!(u32).range(1..=100_000),
        help = "Runs needed in the window before a failure rate counts"
    )]
    pub min_runs: Option<u32>,
    #[arg(
        long,
        value_name = "MINUTES",
        value_parser = clap::value_parser!(u32).range(5..=10080),
        help = "Quiet time after the rule fires (5 to 10080)"
    )]
    pub cooldown_minutes: Option<u32>,
}

/// Who a new rule's alert email goes to and comes from.
#[derive(Args, Debug)]
pub struct AlertEmailArgs {
    #[arg(
        long = "email-to",
        value_name = "ADDRESS|USER",
        help = "Email this recipient: an address or a Groundzero user name (repeatable; none = no email)"
    )]
    pub to: Vec<String>,
    #[arg(
        long = "email-cc",
        value_name = "ADDRESS|USER",
        requires = "to",
        help = "Copy this recipient (repeatable)"
    )]
    pub cc: Vec<String>,
    #[arg(
        long = "email-from",
        value_name = "ADDRESS",
        requires = "to",
        help = "Verified sender address, needed with --email-to (see `gz agents alerts senders`)"
    )]
    pub from: Option<String>,
}

/// Changes to a rule's alert email; left out keeps the stored value.
#[derive(Args, Debug)]
pub struct AlertEmailEditArgs {
    #[arg(
        long = "email-to",
        value_name = "ADDRESS|USER",
        conflicts_with = "no_email",
        help = "Email this recipient (repeatable; replaces the current list)"
    )]
    pub to: Vec<String>,
    #[arg(long, help = "Stop emailing this alert (clears To and Cc)")]
    pub no_email: bool,
    #[arg(
        long = "email-cc",
        value_name = "ADDRESS|USER",
        conflicts_with_all = ["no_cc", "no_email"],
        help = "Copy this recipient (repeatable; replaces the current list)"
    )]
    pub cc: Vec<String>,
    #[arg(long, help = "Copy no one")]
    pub no_cc: bool,
    #[arg(
        long = "email-from",
        value_name = "ADDRESS",
        conflicts_with = "clear_email_from",
        help = "Verified sender address (see `gz agents alerts senders`)"
    )]
    pub from: Option<String>,
    #[arg(long, help = "Remove the sender")]
    pub clear_email_from: bool,
}

#[derive(Subcommand, Debug)]
pub enum AgentVersionsAction {
    #[command(about = "List saved versions, newest first (--limit, default 20, at most 100)")]
    List {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(long, help = "Skip this many versions")]
        offset: Option<u32>,
    },
    #[command(about = "Show one saved version's definition")]
    Show {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(value_parser = clap::value_parser!(u32).range(1..))]
        version: u32,
    },
    #[command(about = "What changed from a saved version to another, or to the current draft")]
    Diff {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(value_parser = clap::value_parser!(u32).range(1..))]
        version: u32,
        #[arg(
            long,
            value_name = "VERSION",
            value_parser = clap::value_parser!(u32).range(1..),
            help = "Compare with this version (default: the current draft)"
        )]
        against: Option<u32>,
    },
    #[command(
        about = "Save a past version as a new draft; it needs approval to go live",
        long_about = "Save a past version as a new draft. The approved version keeps serving \
until the new draft is approved and published."
    )]
    Restore {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(value_parser = clap::value_parser!(u32).range(1..))]
        version: u32,
        #[arg(
            long,
            value_name = "VERSION",
            value_parser = clap::value_parser!(u32).range(1..),
            help = "Refuse if the draft is no longer at this version (default: the version gz reads)"
        )]
        expected_version: Option<u32>,
    },
}

#[derive(Subcommand, Debug)]
pub enum AgentTemplatesAction {
    #[command(about = "List starter templates")]
    List,
    #[command(about = "Show a template's instructions and tools")]
    Show {
        #[arg(help = "Template key, from `gz agents templates list`")]
        key: String,
    },
    #[command(about = "Create a draft agent from a template")]
    Create {
        #[arg(help = "Template key, from `gz agents templates list`")]
        key: String,
        #[arg(long, help = "Agent name: a letter, then letters, digits, _ or -")]
        name: String,
        #[arg(long, help = "Description (default: the template's)")]
        description: Option<String>,
        #[arg(
            long = "tag",
            value_name = "KEY=VALUE",
            help = "Tag the agent (repeatable), e.g. project-id=12"
        )]
        tags: Vec<String>,
        #[arg(
            long = "new-id",
            value_name = "UUID",
            help = "Id for the agent, so a retry can't make two (default: a new one)"
        )]
        new_id: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ExternalAccessAction {
    #[command(about = "Whether external access is on, and since when")]
    Status {
        #[arg(help = "Agent id or name")]
        id: String,
    },
    #[command(
        about = "Turn external access on and show its token once",
        long_about = "Turn external access on and show its token once. If it is already on, \
this replaces the token and the old one stops working. Prefer `gz agents client-tokens`, \
which gives each client its own token, limit and usage."
    )]
    Enable {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            long,
            value_name = "NAME",
            help = "Groundzero Agent (GZAGENT) connection whose service account runs the agent"
        )]
        connection: String,
        #[command(flatten)]
        secret: SecretOutArgs,
        #[arg(long, help = "Don't ask before replacing a token that is already on")]
        yes: bool,
    },
    #[command(about = "Turn external access off; its token stops working")]
    Disable {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(long, help = "Don't ask first")]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ClientTokensAction {
    #[command(about = "List client tokens with their usage (secrets are never shown)")]
    List {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            long,
            value_name = "TIME",
            help = "Usage from, ISO 8601 with offset, e.g. 2026-11-01T00:00:00Z"
        )]
        from: Option<String>,
        #[arg(long, value_name = "TIME", help = "Usage until, ISO 8601 with offset")]
        to: Option<String>,
    },
    #[command(about = "Create a client token and show its secret once")]
    Create {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            long,
            value_name = "NAME",
            help = "Groundzero Agent (GZAGENT) connection whose service account runs the agent"
        )]
        connection: String,
        #[arg(long, help = "Token name, up to 100 characters")]
        name: String,
        #[arg(
            long,
            value_name = "REF",
            help = "Your customer reference, recorded on every run: letters, digits and . _ : @ / -"
        )]
        customer: String,
        #[arg(
            long,
            value_name = "TIME",
            help = "Stop working at, ISO 8601 with offset, e.g. 2027-01-01T00:00:00Z"
        )]
        expires_at: Option<String>,
        #[arg(
            long,
            value_name = "PER_MINUTE",
            value_parser = clap::value_parser!(u32).range(1..=100_000),
            help = "Requests per minute this token may make (default: the service's)"
        )]
        rate_limit: Option<u32>,
        #[command(flatten)]
        secret: SecretOutArgs,
    },
    #[command(about = "Change a client token's request limit")]
    Edit {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            value_name = "TOKEN",
            help = "Token id, from `gz agents client-tokens list`"
        )]
        token_id: String,
        #[arg(
            long,
            value_name = "PER_MINUTE",
            required_unless_present = "default_rate_limit",
            conflicts_with = "default_rate_limit",
            value_parser = clap::value_parser!(u32).range(1..=100_000),
            help = "Requests per minute this token may make"
        )]
        rate_limit: Option<u32>,
        #[arg(long, help = "Use the service's default limit")]
        default_rate_limit: bool,
    },
    #[command(
        about = "Replace a client token's secret and show the new one once",
        long_about = "Replace a client token's secret and show the new one once. The old \
secret stops working; the token keeps its name, customer and usage history."
    )]
    Rotate {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            value_name = "TOKEN",
            help = "Token id, from `gz agents client-tokens list`"
        )]
        token_id: String,
        #[command(flatten)]
        secret: SecretOutArgs,
        #[arg(long, help = "Don't ask first")]
        yes: bool,
    },
    #[command(about = "Revoke a client token; its usage history is kept")]
    Revoke {
        #[arg(help = "Agent id or name")]
        id: String,
        #[arg(
            value_name = "TOKEN",
            help = "Token id, from `gz agents client-tokens list`"
        )]
        token_id: String,
        #[arg(long, help = "Don't ask first")]
        yes: bool,
    },
}

/// Where a secret shown once goes.
#[derive(Args, Debug)]
pub struct SecretOutArgs {
    #[arg(
        long,
        value_name = "FILE",
        help = "Write the secret to this new file (readable only by you) instead of printing it"
    )]
    pub out: Option<std::path::PathBuf>,
}

#[derive(Subcommand, Debug)]
pub enum LogsAction {
    #[command(about = "Run a log export once (spec via --data)")]
    Export {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List export runs")]
    Runs {
        #[arg(long, help = "Only runs of this schedule")]
        schedule: Option<String>,
        #[arg(long, value_parser = ["manual", "scheduled"])]
        trigger: Option<String>,
        #[arg(long, help = "Runs per page (server default 50)")]
        page_size: Option<u32>,
        #[arg(long)]
        offset: Option<u32>,
    },
    #[command(about = "Get an export run")]
    Run { id: String },
    #[command(about = "Delete a run-once export")]
    DeleteRun { id: String },
    #[command(about = "List export schedules")]
    Schedules,
    #[command(about = "Get an export schedule")]
    GetSchedule { name: String },
    #[command(about = "Create an export schedule (spec via --data)")]
    CreateSchedule {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update an export schedule (changed fields via --data)")]
    UpdateSchedule {
        name: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Stop (disable) an export schedule")]
    StopSchedule { name: String },
    #[command(about = "Delete an export schedule")]
    DeleteSchedule { name: String },
}

// ---------- rte ----------

#[derive(Args, Debug)]
pub struct RteArgs {
    #[command(subcommand)]
    pub action: RteAction,
}

#[derive(Subcommand, Debug)]
pub enum RteAction {
    #[command(about = "List runtime environments")]
    List,
    #[command(about = "Register a runtime image")]
    Register {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List runtime image names")]
    Images,
    #[command(about = "List all runtime images, including hidden ones")]
    All,
    #[command(about = "Compute sizes (no subcommand lists them)")]
    Compute {
        #[command(subcommand)]
        action: Option<ComputeAction>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ComputeAction {
    #[command(about = "Get a compute size")]
    Get { id: i64 },
    #[command(about = "Create a compute size")]
    Create { name: String },
    #[command(about = "Replace a compute size's config")]
    Update {
        id: i64,
        #[arg(
            long,
            value_name = "JSON|@FILE",
            help = "Config, e.g. {\"cpu\":\"2\",\"memory\":\"4Gi\"}"
        )]
        config: String,
    },
    #[command(about = "Rename a compute size")]
    Rename { id: i64, name: String },
    #[command(about = "Delete a compute size")]
    Delete { id: i64 },
}

// ---------- sites ----------

#[derive(Args, Debug)]
pub struct SitesArgs {
    #[command(subcommand)]
    pub action: SitesAction,
}

#[derive(Subcommand, Debug)]
pub enum SitesAction {
    #[command(about = "Save a site setting, e.g. theme")]
    Set {
        name: String,
        #[arg(long, value_name = "JSON|@FILE", help = "Setting value (JSON object)")]
        value: String,
    },
    #[command(about = "Get a site setting")]
    Get { name: String },
}

// ---------- request / completion ----------

#[derive(Args, Debug)]
pub struct RequestArgs {
    #[arg(
        help = "Service key (see `gz doctor`), e.g. lakehouse, etl, chat, datasets, git; the web app's API names (projects, access, Identity) work too"
    )]
    pub service: String,
    #[arg(help = "HTTP method")]
    pub method: String,
    #[arg(help = "Path, e.g. /lakehouse/warehouse")]
    pub path: String,
    #[command(flatten)]
    pub body: BodyArgs,
}

#[derive(Args, Debug)]
pub struct CompletionArgs {
    #[arg(
        value_parser = ["bash", "zsh", "fish", "powershell", "pwsh", "elvish"],
        help = "Shell: bash, zsh, fish, powershell, elvish"
    )]
    pub shell: String,
}

#[derive(Args, Debug)]
pub struct UpdateArgs {
    #[arg(long, help = "Only check; don't download or replace anything")]
    pub check: bool,
    #[arg(
        long,
        value_name = "TAG",
        help = "Install a specific release tag (e.g. v0.2.0)"
    )]
    pub version: Option<String>,
}

// ---------- projects ----------

#[derive(Args, Debug)]
pub struct ProjectsArgs {
    #[command(subcommand)]
    pub action: ProjectsAction,
}

#[derive(Subcommand, Debug)]
pub enum ProjectsAction {
    #[command(about = "List DE/ML projects")]
    List,
    #[command(about = "Get a project")]
    Get { id: String },
    #[command(about = "Create a project")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Set a project's description")]
    Update {
        id: String,
        #[arg(long)]
        description: String,
    },
    #[command(about = "Rename a project")]
    Rename { id: String, name: String },
    #[command(about = "Transfer a project to another owner (admins)")]
    SetOwner { id: String, owner: String },
    #[command(about = "Delete a project")]
    Delete { id: String },
    #[command(about = "List jobs in a project")]
    Jobs { project: String },
    #[command(about = "Get a job")]
    Job {
        #[arg(help = PROJECT_OF_JOB_HELP)]
        project: String,
        #[arg(help = "Job id or name")]
        job: String,
    },
    #[command(about = "Create a job in a project")]
    CreateJob {
        project: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a job's code and/or config (unchanged parts are kept)")]
    UpdateJob {
        project: String,
        job: String,
        #[arg(long, value_name = "@FILE|TEXT", help = "New job source")]
        code: Option<String>,
        #[arg(long, value_name = "JSON|@FILE", help = "Config fields to change")]
        config: Option<String>,
    },
    #[command(
        about = "Rename a job",
        override_usage = "gz projects rename-job <PROJECT> <JOB> <NAME>"
    )]
    RenameJob {
        #[arg(
            value_name = "PROJECT JOB NAME",
            num_args = 2..=3,
            required = true,
            help = "Project and job (ids or names) and the new name (the project may be left out)"
        )]
        args: Vec<String>,
    },
    #[command(
        about = "Delete a job",
        override_usage = "gz projects delete-job <PROJECT> <JOB>"
    )]
    DeleteJob {
        #[command(flatten)]
        ids: ProjectJobArgs,
    },
    #[command(
        about = "Run history of a job, newest first",
        override_usage = "gz projects job-runs <PROJECT> <JOB>"
    )]
    JobRuns {
        #[command(flatten)]
        ids: ProjectJobArgs,
    },
    #[command(about = "List published jobs")]
    Published,
    #[command(about = "Get a published job by name")]
    PublishedJob { name: String },
    #[command(about = "Publish a job")]
    Publish {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(
        about = "Unpublish a job",
        override_usage = "gz projects unpublish <PROJECT> <JOB> <PUBLISHED_NAME>"
    )]
    Unpublish {
        #[arg(
            value_name = "PROJECT JOB PUBLISHED_NAME",
            num_args = 2..=3,
            required = true,
            help = "Project and job (ids or names) and the name it was published as (the project may be left out)"
        )]
        args: Vec<String>,
    },
    #[command(about = "Check a job name exists")]
    JobExists { project: String, name: String },
}

/// `<PROJECT> <JOB>`, as `gz projects job` takes them. The job alone, the
/// older form, still works where the route needs only the job.
#[derive(Args, Debug, Clone)]
pub struct ProjectJobArgs {
    #[arg(
        value_name = "PROJECT JOB",
        num_args = 1..=2,
        required = true,
        help = "Project and job, ids or names (the project may be left out)"
    )]
    pub ids: Vec<String>,
}

// ---------- datasets ----------

/// Datasets are Designer objects; this top-level command exists because people (and gz code)
/// look for them by name, not under `designer`.
#[derive(Args, Debug)]
pub struct DatasetsArgs {
    #[command(subcommand)]
    pub action: Option<DatasetsAction>,
}

#[derive(Subcommand, Debug)]
pub enum DatasetsAction {
    #[command(about = "List datasets (the default)")]
    List,
    #[command(about = "Get a dataset")]
    Get { id: String },
    #[command(
        about = "Live streams of streaming datasets: start, watch, runs, always-on, alerts",
        long_about = crate::cmd::dataset_streams::args::STREAMS_ABOUT
    )]
    Streams {
        #[command(subcommand)]
        action: crate::cmd::dataset_streams::StreamsAction,
    },
}

impl DatasetsArgs {
    /// The Designer action this shortcut stands for; `None` for the
    /// stream commands, which are not Designer actions.
    pub fn designer_action(&self) -> Option<DesignerAction> {
        match &self.action {
            None | Some(DatasetsAction::List) => Some(DesignerAction::Datasets),
            Some(DatasetsAction::Get { id }) => Some(DesignerAction::Dataset { id: id.clone() }),
            Some(DatasetsAction::Streams { .. }) => None,
        }
    }
}

// ---------- designer ----------

#[derive(Args, Debug)]
pub struct DesignerArgs {
    #[command(subcommand)]
    pub action: DesignerAction,
}

#[derive(Subcommand, Debug)]
pub enum DesignerAction {
    #[command(about = "List datasets")]
    Datasets,
    #[command(about = "Get a dataset")]
    Dataset { id: String },
    #[command(about = "Create a dataset")]
    CreateDataset {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a dataset")]
    UpdateDataset {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List dashboards")]
    Dashboards,
    #[command(about = "Get a dashboard")]
    Dashboard { id: String },
    #[command(about = "Create a dashboard")]
    CreateDashboard {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a dashboard")]
    UpdateDashboard {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List published dashboards")]
    Published,
    #[command(about = "Publish a dashboard")]
    Publish {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Unpublish a dashboard")]
    Unpublish { dashboard: String, name: String },
    #[command(about = "List visualizations")]
    Visualizations,
    #[command(about = "Get a visualization")]
    Visualization { id: String },
    #[command(about = "Create a visualization")]
    CreateVisualization {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a visualization")]
    UpdateVisualization {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List filters")]
    Filters,
    #[command(about = "Get a filter")]
    Filter { id: String },
    #[command(about = "Create a filter")]
    CreateFilter {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a filter")]
    UpdateFilter {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Rename a dataset, dashboard, visualization, or filter")]
    Rename {
        kind: DesignerKind,
        id: String,
        name: String,
    },
    #[command(about = "Delete a dataset, dashboard, visualization, or filter")]
    Delete { kind: DesignerKind, id: String },
    #[command(about = "Check whether a dashboard name is taken")]
    DashboardExists { name: String },
    #[command(about = "Get a published dashboard by name")]
    PublishedDashboard { name: String },
}

/// Designer resources that share the same CRUD routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DesignerKind {
    Dataset,
    Dashboard,
    Visualization,
    Filter,
}

// ---------- workspaces ----------

#[derive(Args, Debug)]
pub struct WorkspacesArgs {
    #[command(subcommand)]
    pub action: WorkspacesAction,
}

#[derive(Subcommand, Debug)]
pub enum WorkspacesAction {
    #[command(about = "List workspaces")]
    List,
    #[command(about = "List a workspace folder's contents")]
    Contents { id: String },
    #[command(about = "Create a workspace")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Create inside a workspace folder")]
    CreateIn {
        folder: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Get a workspace")]
    Get { id: String },
    #[command(about = "Rename a workspace")]
    Rename { id: String, name: String },
    #[command(about = "Move a workspace under another folder")]
    Move {
        id: String,
        #[arg(long, help = "Destination folder id or name")]
        parent: i64,
    },
    #[command(about = "Transfer a workspace to another owner (admins)")]
    SetOwner { id: String, owner: String },
    #[command(about = "Delete a workspace")]
    Delete { id: String },
    #[command(about = "Remove an item from a workspace")]
    Remove { workspace: String, id: String },
    #[command(about = "Check a dashboard exists in a workspace")]
    Exists { parent: String, name: String },
    #[command(about = "Add a dashboard to a workspace")]
    AddDashboard {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Get a workspace dashboard")]
    Dashboard { parent: String, dashboard: String },
}

// ---------- schedules ----------

#[derive(Args, Debug)]
pub struct SchedulesArgs {
    #[command(subcommand)]
    pub action: SchedulesAction,
}

#[derive(Subcommand, Debug)]
pub enum SchedulesAction {
    #[command(about = "List schedules")]
    List,
    #[command(about = "Get a schedule")]
    Get { id: String },
    #[command(about = "Create a schedule")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a schedule")]
    Update {
        id: String,
        name: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete a schedule")]
    Delete { id: String, name: String },
    #[command(about = "Start a schedule")]
    Start { id: String, name: String },
    #[command(about = "Stop a schedule")]
    Stop { id: String, name: String },
    #[command(about = "Run a schedule once now (cron + jobDetails via --data)")]
    Run {
        id: String,
        name: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "A schedule's runs")]
    Runs { id: String },
    #[command(about = "Schedule executions")]
    Executions,
    #[command(about = "Email notifications of a schedule")]
    Email {
        #[command(subcommand)]
        action: ScheduleEmailAction,
    },
    #[command(about = "Flow schedules, as the Scheduler page lists them beside job schedules")]
    Flows {
        #[arg(
            long,
            value_name = "PROJECT",
            help = "Only flows of this project (repeatable)"
        )]
        project: Vec<i64>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ScheduleEmailAction {
    #[command(about = "Notification types (success, failure, …)")]
    Types,
    #[command(about = "Placeholders usable in subject and body")]
    Parameters,
    #[command(about = "List a schedule's email notifications")]
    List { schedule: String },
    #[command(about = "Add an email notification (fields via --data)")]
    Add {
        schedule: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Replace an email notification (fields via --data)")]
    Update {
        schedule: String,
        notification: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Delete an email notification")]
    Delete {
        schedule: String,
        notification: String,
    },
}

// ---------- permissions ----------

#[derive(Args, Debug)]
pub struct PermissionsArgs {
    #[command(subcommand)]
    pub action: PermissionsAction,
}

#[derive(Subcommand, Debug)]
pub enum PermissionsAction {
    #[command(about = "List resource types")]
    List,
    #[command(about = "List resources of a type")]
    Resources { resource_type: String },
    #[command(about = "Grant permissions")]
    Grant {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "List effects (allow / deny)")]
    Effects,
    #[command(about = "Access types for a resource type")]
    AccessTypes { resource_type: String },
    #[command(about = "Get a policy")]
    Policy {
        resource_type: String,
        effect: String,
        permission: String,
    },
    #[command(about = "Resource policy")]
    ResourcePolicy {
        resource_type: String,
        resource: String,
        effect: String,
        permission: String,
    },
    #[command(about = "A user's cached permissions for a resource type")]
    UserCache {
        username: String,
        resource_type: String,
    },
    #[command(about = "Remove access")]
    RemoveAccess {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "API keys")]
    ApiKey {
        #[command(subcommand)]
        action: ApiKeyAction,
    },
}

#[derive(Subcommand, Debug)]
pub enum ApiKeyAction {
    #[command(about = "List a user's API keys")]
    List { username: String },
    #[command(about = "Create an API key for a user")]
    Create {
        username: String,
        #[arg(long, help = "What the key is for")]
        use_case: String,
    },
    #[command(about = "Enable an API key")]
    Enable { id: String },
    #[command(about = "Disable an API key")]
    Disable { id: String },
}

// ---------- connections ----------

#[derive(Args, Debug)]
pub struct ConnectionsArgs {
    #[command(subcommand)]
    pub action: ConnectionsAction,
}

#[derive(Subcommand, Debug)]
pub enum ConnectionsAction {
    #[command(about = "List connections")]
    List,
    #[command(about = "Get a connection")]
    Get { id: String },
    #[command(about = "Create a connection")]
    Create {
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Update a connection")]
    Update {
        id: String,
        #[command(flatten)]
        body: BodyArgs,
    },
    #[command(about = "Rename a connection")]
    Rename { id: String, name: String },
    #[command(about = "Delete a connection")]
    Delete { id: String },
}

// ---------- admin ----------

#[derive(Args, Debug)]
pub struct AdminArgs {
    #[command(subcommand)]
    pub action: AdminAction,
}

/// Confirmation for actions that change or remove other people's access.
#[derive(Args, Debug, Clone, Copy)]
pub struct Confirm {
    #[arg(long, short = 'y', help = "Don't ask for confirmation")]
    pub yes: bool,
}

#[derive(Subcommand, Debug)]
pub enum AdminAction {
    #[command(about = "Users in the Cognito user pool")]
    Users {
        #[command(subcommand)]
        action: AdminUsersAction,
    },
    #[command(about = "User groups")]
    Groups {
        #[command(subcommand)]
        action: AdminGroupsAction,
    },
    #[command(about = "Chat spending limits per user or group")]
    Budgets {
        #[command(subcommand)]
        action: AdminBudgetsAction,
    },
    #[command(
        about = "Sites: list, add, disable",
        long_about = "Sites of this environment, as the admin console's Sites page shows them. With no subcommand, lists them."
    )]
    Sites {
        #[command(subcommand)]
        action: Option<AdminSitesAction>,
    },
    #[command(
        about = "Approved git repositories that dataset editors may use",
        long_about = "The approved git repository registry from the admin console's Git Repositories page. A repository approved for a site shows in that site's dataset editors. Admin group only."
    )]
    GitRepos {
        #[command(subcommand)]
        action: AdminGitReposAction,
    },
    #[command(about = "Site database migrations (read-only)")]
    Migrations {
        #[command(subcommand)]
        action: AdminMigrationsAction,
    },
    #[command(about = "Verified sender emails for notifications")]
    Emails {
        #[command(subcommand)]
        action: AdminEmailsAction,
    },
    #[command(about = "Account details (client, plan)")]
    Client,
    #[command(about = "Monthly bill")]
    Billing {
        #[arg(long, help = "e.g. 2026")]
        year: i32,
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=12), help = "1-12")]
        month: u8,
        #[arg(long, help = "Only this site (default: all sites)")]
        site: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum AdminUsersAction {
    #[command(about = "List users (the first 60; --limit shows fewer)")]
    List,
    #[command(about = "Show one user")]
    Get { username: String },
    #[command(about = "Invite a user (emails a temporary password)")]
    Create {
        username: String,
        #[arg(long)]
        email: String,
        #[arg(long, help = "Site the user belongs to")]
        site: Option<String>,
    },
    #[command(about = "Delete a user")]
    Delete {
        username: String,
        #[command(flatten)]
        confirm: Confirm,
    },
    #[command(about = "Block a user from signing in")]
    Disable {
        username: String,
        #[command(flatten)]
        confirm: Confirm,
    },
    #[command(about = "Let a disabled user sign in again")]
    Enable { username: String },
    #[command(
        about = "Set a user's password (permanent)",
        long_about = "Set another user's password, as the web's Change password row action does. The password is permanent: the user signs in with it and is not asked to change it (the admin API sets every password permanent; it has no temporary option).\n\nThe password needs at least 12 characters, with an upper-case letter, a lower-case letter, a number and a symbol. It is read from a hidden prompt (typed twice), or from the first line of stdin with --password-stdin; never from the command line."
    )]
    SetPassword {
        username: String,
        #[arg(long, help = "Read the new password from the first line of stdin")]
        password_stdin: bool,
        #[command(flatten)]
        confirm: Confirm,
    },
    #[command(
        about = "Import users from a CSV file",
        long_about = "Import users in bulk from a CSV file, as the web's Import users does: a Cognito user import job.\n\nThe file is Cognito's user import CSV: a header row with the user pool's attribute columns (the pool's CSV header, from the Cognito console's Import users page), including cognito:username, then one user per line. At most 100 MB, as in the web app.\n\nThe import runs in the background. gz prints its job ID; follow it with `gz admin users import-status <JOB_ID>`, or pass --wait here."
    )]
    Import {
        #[arg(help = "CSV file of users")]
        file: String,
        #[arg(
            long,
            help = "Wait for the import to finish, checking every 10 seconds"
        )]
        wait: bool,
    },
    #[command(about = "Status of a user import job")]
    ImportStatus {
        #[arg(help = "Job ID printed by `gz admin users import`")]
        job_id: String,
        #[arg(
            long,
            help = "Wait for the import to finish, checking every 10 seconds"
        )]
        wait: bool,
    },
    #[command(about = "Groups a user belongs to")]
    Groups { username: String },
    #[command(about = "Add a user to a group")]
    AddGroup { username: String, group: String },
    #[command(about = "Remove a user from a group")]
    RemoveGroup {
        username: String,
        group: String,
        #[command(flatten)]
        confirm: Confirm,
    },
}

#[derive(Subcommand, Debug)]
pub enum AdminGroupsAction {
    #[command(about = "List groups (the first 60; --limit shows fewer)")]
    List,
    #[command(about = "Users in a group")]
    Members {
        group: String,
        #[arg(
            long,
            value_name = "TOKEN",
            help = "Next page (token printed by the previous list)"
        )]
        next: Option<String>,
    },
    #[command(about = "Create a group")]
    Create {
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long, help = "Lower wins when a user is in several groups")]
        precedence: Option<u32>,
    },
    #[command(about = "Delete a group")]
    Delete {
        name: String,
        #[command(flatten)]
        confirm: Confirm,
    },
    #[command(
        about = "Add several users to a group",
        long_about = "Add several users to a group in one request, as the web's Add users to group does. Name the users as arguments, in a file (one per line), or both. The server adds them one by one and stops at the first it cannot add, so users before that one are already in the group."
    )]
    AddMembers {
        group: String,
        #[arg(help = "Usernames to add")]
        users: Vec<String>,
        #[arg(
            long,
            value_name = "FILE",
            help = "Read usernames from a file, one per line (- for stdin)"
        )]
        from_file: Option<String>,
    },
    #[command(
        about = "Remove several users from a group",
        long_about = "Remove several users from a group in one request. Name the users as arguments, in a file (one per line), or both. The server removes them one by one and stops at the first it cannot remove, so users before that one are already out of the group."
    )]
    RemoveMembers {
        group: String,
        #[arg(help = "Usernames to remove")]
        users: Vec<String>,
        #[arg(
            long,
            value_name = "FILE",
            help = "Read usernames from a file, one per line (- for stdin)"
        )]
        from_file: Option<String>,
        #[command(flatten)]
        confirm: Confirm,
    },
    #[command(about = "Built-in system groups")]
    System,
    #[command(about = "Groups used for workspace sharing")]
    Workspace,
}

#[derive(Subcommand, Debug)]
pub enum AdminSitesAction {
    #[command(about = "List sites (also what `gz admin sites` alone does)")]
    List,
    #[command(
        about = "Add a site",
        long_about = "Add a site, as the admin console's Add site does. The server sets the site up in full: its database and migrations, a user group named after it, its scheduler group, log group, Kubernetes namespace, connection encryption key and web address. That can take a while.\n\nThe name becomes part of the site's web address, database, namespace and group, so gz takes lower-case letters and digits only, starting with a letter, at most 45 characters."
    )]
    Add {
        #[arg(help = "Site name, e.g. finance")]
        name: String,
    },
    #[command(
        about = "Disable a site",
        long_about = "Disable a site, as the admin console's Delete site does: its web address is removed, its scheduler group is deleted with every schedule in it, and it shows as inactive. Its database is kept, but neither gz nor the web can enable the site again."
    )]
    Disable {
        #[arg(help = "Site name")]
        name: String,
        #[command(flatten)]
        confirm: Confirm,
    },
}

/// The git providers the registry accepts (site manager GIT_REPOSITORY_SCHEMA).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum GitProvider {
    Github,
    Gitlab,
    Bitbucket,
    AzureDevops,
    Codecommit,
}

impl GitProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            GitProvider::Github => "github",
            GitProvider::Gitlab => "gitlab",
            GitProvider::Bitbucket => "bitbucket",
            GitProvider::AzureDevops => "azure-devops",
            GitProvider::Codecommit => "codecommit",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum AdminGitReposAction {
    #[command(about = "List the registry: every approval, active or removed")]
    List {
        #[arg(long, help = "Only this site's repositories")]
        site: Option<String>,
        #[arg(long, value_enum, help = "Only this provider's repositories")]
        provider: Option<GitProvider>,
        #[arg(long, help = "Only active approvals (hide removed ones)")]
        active: bool,
    },
    #[command(
        about = "Approve a repository for a site",
        long_about = "Approve a repository for a site's dataset editors. Approving one that was removed before makes it active again and updates its name."
    )]
    Add {
        #[arg(long, help = "Site the repository is approved for")]
        site: String,
        #[arg(long, value_enum)]
        provider: GitProvider,
        #[arg(
            long,
            value_name = "ID",
            help = "The repository's ID at the provider, as its API reports it"
        )]
        repository_id: String,
        #[arg(long, value_name = "NAME", help = "Repository name to show")]
        name: String,
        #[arg(long, default_value = "", help = "Bitbucket workspace")]
        workspace: String,
        #[arg(long, default_value = "", help = "Azure DevOps organization")]
        organization: String,
        #[arg(long, default_value = "", help = "CodeCommit AWS region")]
        region: String,
    },
    #[command(about = "Remove an approval (its ID is in `gz admin git-repos list`)")]
    Remove {
        #[arg(help = "Registry ID")]
        registry_id: u64,
        #[command(flatten)]
        confirm: Confirm,
    },
}

#[derive(Subcommand, Debug)]
pub enum AdminMigrationsAction {
    #[command(
        about = "Each site's schema version and pending migrations",
        long_about = "Each site's database migration state from Site Manager: the newest version applied, how many migrations there are, which are pending, which changed after they were applied, and versions the site has that this release does not know. Admin group only, read from the admin console."
    )]
    Status {
        #[arg(long, help = "Only this site")]
        site: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum BudgetSubject {
    User,
    Group,
}

impl BudgetSubject {
    pub fn as_str(self) -> &'static str {
        match self {
            BudgetSubject::User => "user",
            BudgetSubject::Group => "group",
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum AdminBudgetsAction {
    #[command(about = "All budgets for users or groups")]
    List {
        #[arg(long = "for", value_enum, default_value = "user")]
        subject: BudgetSubject,
        #[arg(long, help = "Site (default: your profile's site)")]
        site: Option<String>,
    },
    #[command(about = "Budget of one user or group")]
    Get {
        name: String,
        #[arg(long = "for", value_enum, default_value = "user")]
        subject: BudgetSubject,
        #[arg(long)]
        site: Option<String>,
    },
    #[command(about = "Set a monthly limit")]
    Set {
        name: String,
        #[arg(long, help = "Limit in US cents, e.g. 5000 = $50")]
        limit_cents: u64,
        #[arg(long = "for", value_enum, default_value = "user")]
        subject: BudgetSubject,
        #[arg(long)]
        site: Option<String>,
    },
    #[command(about = "Remove a limit")]
    Remove {
        name: String,
        #[arg(long = "for", value_enum, default_value = "user")]
        subject: BudgetSubject,
        #[arg(long)]
        site: Option<String>,
        #[command(flatten)]
        confirm: Confirm,
    },
}

#[derive(Subcommand, Debug)]
pub enum AdminEmailsAction {
    #[command(about = "List sender emails and their verification state")]
    List,
    #[command(about = "Add a sender email (AWS sends a verification mail)")]
    Add { email: String },
    #[command(about = "Remove a sender email")]
    Remove {
        email: String,
        #[command(flatten)]
        confirm: Confirm,
    },
}

// ---------- search ----------

#[derive(Args, Debug)]
pub struct SearchArgs {
    #[arg(help = "What to look for (typos are fine)")]
    pub query: String,
    #[arg(
        long,
        value_delimiter = ',',
        help = "Only these kinds, e.g. dashboard,dataset"
    )]
    pub kinds: Vec<String>,
}

const IMPACT_ABOUT: &str = "What depends on a table, a column, or the jobs behind changed files.

gz follows the lineage the platform records (the catalog's lineage pages read \
the same graph): tables written from the table, jobs and datasets that read it, \
and then visualizations and dashboards built on those datasets and agents \
grounded on their ontology models. A column follows column lineage where it \
exists; where only table-level lineage does, the entry says the column-level \
answer is not known.

--changed and --git map files to jobs the way `gz sync` does (gz-sync.toml, or \
one job per .py file named after it), then report what the tables those jobs \
write feed. Files that map to no job are listed, not errors.

Exit codes: 0 nothing protected is affected, 2 dependents of a --fail-on kind \
(or the folder's `[impact] fail_on`) exist, 1 gz could not tell.

Examples:
  gz impact sales.orders                         everything downstream, 3 hops
  gz impact sales.orders.amount --depth 5        one column
  gz impact --changed etl/clean_orders.py
  gz impact --git origin/main --fail-on dashboards,agents   for CI";

#[derive(Args, Debug)]
pub struct ImpactArgs {
    #[arg(
        value_name = "DB.TABLE[.COLUMN]",
        required_unless_present_any = ["changed", "git"],
        help = "Tables (database.table) or columns (database.table.column)"
    )]
    pub targets: Vec<String>,
    #[arg(
        long,
        value_name = "FILE",
        num_args = 1..,
        conflicts_with_all = ["targets", "git"],
        help = "Changed job files: report what the tables their jobs write feed"
    )]
    pub changed: Vec<String>,
    #[arg(
        long,
        value_name = "BASE_REF",
        conflicts_with = "targets",
        help = "Use the files changed since this git ref (e.g. origin/main)"
    )]
    pub git: Option<String>,
    #[arg(
        long,
        default_value = ".",
        help = "The synced folder of job files (holds gz-sync.toml or .gz-sync.json)"
    )]
    pub dir: String,
    #[arg(
        long,
        help = "Project of the jobs (default: the folder's [impact] project or last sync)"
    )]
    pub project: Option<i64>,
    #[arg(
        long,
        default_value = "3",
        value_parser = clap::value_parser!(u32).range(1..=10),
        help = "Table hops to follow downstream (1-10)"
    )]
    pub depth: u32,
    #[arg(
        long,
        value_name = "KINDS",
        value_delimiter = ',',
        help = "Exit 2 when dependents of these kinds exist: tables, jobs, datasets, visualizations, dashboards, agents"
    )]
    pub fail_on: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn gz_datasets_lists_by_default_and_gets_by_id() {
        let action = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Datasets(datasets) => datasets.designer_action(),
            other => panic!("parsed as {other:?}"),
        };
        assert!(matches!(
            action(&["gz", "datasets"]),
            Some(DesignerAction::Datasets)
        ));
        assert!(matches!(
            action(&["gz", "datasets", "list"]),
            Some(DesignerAction::Datasets)
        ));
        assert!(matches!(
            action(&["gz", "datasets", "get", "1888"]),
            Some(DesignerAction::Dataset { id }) if id == "1888"
        ));
        assert!(action(&["gz", "datasets", "streams", "list"]).is_none());
    }

    /// Same name *and* type as the global flag, so clap reads it safely:
    /// `configure --host` is how the global override gets saved.
    const SAFE_REUSE: &[(&str, &str)] = &[("configure", "host")];

    /// A subcommand flag named like a global one with a different type (e.g.
    /// `--limit: u32` vs the global `usize`) compiles but panics when parsed.
    #[test]
    fn no_subcommand_reuses_a_global_flag_name() {
        let root = Cli::command();
        let globals: Vec<String> = root
            .get_arguments()
            .filter(|a| a.is_global_set())
            .map(|a| a.get_id().to_string())
            .collect();
        let mut stack: Vec<(String, clap::Command)> = root
            .get_subcommands()
            .map(|c| (c.get_name().to_string(), c.clone()))
            .collect();
        while let Some((path, command)) = stack.pop() {
            for arg in command.get_arguments() {
                let id = arg.get_id().to_string();
                let allowed = SAFE_REUSE.contains(&(path.as_str(), id.as_str()));
                assert!(
                    !globals.contains(&id) || arg.is_global_set() || allowed,
                    "`gz {path}` redefines global --{id}"
                );
            }
            for sub in command.get_subcommands() {
                stack.push((format!("{path} {}", sub.get_name()), sub.clone()));
            }
        }
    }
}
