//! The `gz datasets streams` command line.

use clap::{Args, Subcommand, ValueEnum};

pub const STREAMS_ABOUT: &str = "\
A streaming dataset runs in a pod of its own and publishes a numbered frame \
(its whole current result) as new records arrive. Each stream is named by the \
streamKey its start answers with: the shared stream of the saved code, one per \
set of filter values, and designers' private previews of unsaved code.

A stream nobody watches stops by itself after about a minute; `watch` is what \
keeps it on. An always-on stream (`job`) runs without watchers, restarts on \
failure and can write each frame to a lakehouse table.

Examples:
  gz datasets streams list
  gz datasets streams start 41 --filter Region.value=\"('EU')\" --watch
  gz datasets streams watch 41
  gz datasets streams job set 41 --on --sink-connection lake --sink-database sales --sink-table orders_live
  gz datasets streams alerts set 41 --rule lag=on,seconds=60,minutes=5 --recipient ops@example.com";

#[derive(Subcommand, Debug)]
pub enum StreamsAction {
    #[command(about = "The site's running streams you may run, with their stats")]
    List {
        #[arg(
            long,
            value_name = "DATASET",
            help = "Only this dataset's streams (id or name)"
        )]
        dataset: Option<i64>,
    },
    #[command(
        about = "Start a dataset's stream, or join it when it already runs",
        after_help = START_HELP
    )]
    Start(StartArgs),
    #[command(about = "Stop one stream, or every stream of a dataset, for everyone watching")]
    Stop {
        #[arg(help = "Dataset id or name")]
        dataset: i64,
        #[arg(
            long,
            value_name = "KEY",
            help = "Only this stream (from `list` or `start`)"
        )]
        stream: Option<String>,
        #[arg(long, short = 'y', help = "Don't ask (needed when not interactive)")]
        yes: bool,
    },
    #[command(
        about = "Watch a stream's frames as they arrive (watching keeps it running)",
        after_help = "Without --stream gz watches the dataset's only running stream.\n\nExamples:\n  gz datasets streams watch 41\n  gz datasets streams watch 41 --once -o json"
    )]
    Watch(WatchArgs),
    #[command(about = "A stream's past and current runs, newest first")]
    Runs {
        #[arg(help = "Dataset id or name")]
        dataset: i64,
        #[arg(
            long,
            value_name = "KEY",
            required_unless_present = "always_on",
            conflicts_with = "always_on",
            help = "The stream's key"
        )]
        stream: Option<String>,
        #[arg(long, help = "The dataset's always-on stream")]
        always_on: bool,
        #[arg(
            long,
            value_name = "STARTED_AT/RUN",
            help = "The page after this run (the `next page` hint of the page before)"
        )]
        before: Option<String>,
    },
    #[command(about = "One run: its stats, samples, events and alerts")]
    Run {
        #[arg(help = "Dataset id or name")]
        dataset: i64,
        #[arg(help = "The run's jobIdentifier (from `runs` or `list`)")]
        run: String,
        #[arg(
            long,
            value_name = "KEY",
            help = "The stream's key (the always-on stream when left out)"
        )]
        stream: Option<String>,
    },
    #[command(about = "The dataset's always-on stream: settings, restart, turn off, take over")]
    Job {
        #[command(subcommand)]
        action: JobAction,
    },
    #[command(about = "Whether an always-on stream may write a lakehouse table in a mode")]
    SinkCheck {
        #[arg(help = "Dataset id or name")]
        dataset: i64,
        #[command(flatten)]
        target: SinkTargetArgs,
    },
    #[command(about = "Alert rules, recipients and sender of a stream")]
    Alerts {
        #[command(subcommand)]
        action: AlertsAction,
    },
}

const START_HELP: &str = "\
The shared stream runs the dataset's saved code. Placeholders in it \
({{Region.value}}) need a value each: --filter Region.value=\"('EU')\", as a \
dashboard filter renders it. --preview runs other code (--code) for you alone \
and needs Edit on the dataset. Runtime, compute and workers come from the \
dataset's run settings unless given.

Examples:
  gz datasets streams start 41
  gz datasets streams start 41 --filter Region.value=\"('EU','US')\" --watch
  gz datasets streams start 41 --preview --code @draft.py --watch
  gz datasets streams start 41 --join-only";

#[derive(Args, Debug)]
pub struct StartArgs {
    #[arg(help = "Dataset id or name")]
    pub dataset: i64,
    #[arg(
        long = "filter",
        value_name = "NAME.PROP=VALUE",
        help = "The value a {{NAME.PROP}} placeholder is rendered as (repeatable)"
    )]
    pub filters: Vec<String>,
    #[arg(
        long,
        help = "Run --code (or the saved code) as your own private preview"
    )]
    pub preview: bool,
    #[arg(
        long,
        value_name = "CODE|@FILE",
        requires = "preview",
        help = "The code a preview runs (default: the saved code)"
    )]
    pub code: Option<String>,
    #[arg(long, help = "Compute size id or name (default: the dataset's)")]
    pub compute: Option<i64>,
    #[arg(long, help = "Runtime image, Spark or DuckDB (default: the dataset's)")]
    pub rte: Option<String>,
    #[arg(
        long,
        value_name = "N",
        help = "Minimum workers (default: the dataset's, else 2)"
    )]
    pub workers: Option<u32>,
    #[arg(
        long,
        value_name = "N",
        value_parser = clap::value_parser!(u32).range(1..=1000),
        help = "Maximum workers, 1 to 1000 (default: the dataset's)"
    )]
    pub max_workers: Option<u32>,
    #[arg(
        long,
        value_name = "N",
        help = "GPU size (default: the dataset's, else 0)"
    )]
    pub gpu: Option<u32>,
    #[arg(
        long,
        value_name = "CONNECTION",
        help = "Spark: the S3 connection for the checkpoint"
    )]
    pub checkpoint_connection: Option<String>,
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Spark: the checkpoint folder in that connection"
    )]
    pub checkpoint_location: Option<String>,
    #[arg(long, help = "Only join a running stream; never start one")]
    pub join_only: bool,
    #[arg(long, help = "Watch the stream's frames after it starts")]
    pub watch: bool,
}

#[derive(Args, Debug)]
pub struct WatchArgs {
    #[arg(help = "Dataset id or name")]
    pub dataset: i64,
    #[arg(
        long,
        value_name = "KEY",
        help = "The stream's key (default: the dataset's only running stream)"
    )]
    pub stream: Option<String>,
    #[arg(long, help = "Print the latest frame and stop")]
    pub once: bool,
    #[arg(
        long,
        value_name = "SECS",
        default_value_t = 2,
        value_parser = clap::value_parser!(u64).range(1..=30),
        help = "Seconds between polls, 1 to 30 (a stream stops a minute after its last poll)"
    )]
    pub every: u64,
}

#[derive(Subcommand, Debug)]
pub enum JobAction {
    #[command(about = "The always-on stream's settings and state")]
    Get {
        #[arg(help = "Dataset id or name")]
        dataset: i64,
    },
    #[command(
        about = "Turn the always-on stream on or off, or change its settings and table",
        after_help = JOB_SET_HELP
    )]
    Set(JobSetArgs),
    #[command(about = "Restart the always-on stream now")]
    Restart(DatasetYes),
    #[command(about = "Turn the always-on stream off (its settings are kept)")]
    TurnOff(DatasetYes),
    #[command(about = "Make yourself the always-on stream's owner; it then runs as you")]
    TakeOver(DatasetYes),
    #[command(about = "Forget the stream's checkpoint: it starts again from the source's start")]
    ResetCheckpoint(DatasetYes),
}

const JOB_SET_HELP: &str = "\
Settings left out keep their saved value; a new always-on stream starts from \
the dataset's run settings. A table (sink) needs a connection, database and \
table; mode append is the default, upsert takes --partition-hint.

Examples:
  gz datasets streams job set 41 --on
  gz datasets streams job set 41 --sink-connection lake --sink-database sales --sink-table orders_live --sink-mode upsert --restart-now
  gz datasets streams job set 41 --no-sink";

#[derive(Args, Debug)]
pub struct DatasetYes {
    #[arg(help = "Dataset id or name")]
    pub dataset: i64,
    #[arg(long, short = 'y', help = "Don't ask (needed when not interactive)")]
    pub yes: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum OnOff {
    On,
    Off,
}

impl OnOff {
    pub fn is_on(self) -> bool {
        self == Self::On
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SinkMode {
    Append,
    Upsert,
    Replace,
}

impl SinkMode {
    pub fn key(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Upsert => "upsert",
            Self::Replace => "replace",
        }
    }
}

#[derive(Args, Debug)]
pub struct JobSetArgs {
    #[arg(help = "Dataset id or name")]
    pub dataset: i64,
    #[arg(long, conflicts_with = "off", help = "Turn the always-on stream on")]
    pub on: bool,
    #[arg(long, help = "Turn it off (the settings are saved)")]
    pub off: bool,
    #[arg(
        long,
        value_enum,
        value_name = "ON|OFF",
        help = "Restart it by itself after a failure"
    )]
    pub auto_restart: Option<OnOff>,
    #[arg(long, help = "Compute size id or name")]
    pub compute: Option<i64>,
    #[arg(long, help = "Runtime image, Spark or DuckDB")]
    pub rte: Option<String>,
    #[arg(
        long,
        value_name = "CONNECTION",
        help = "Write each frame to a table through this lakehouse connection"
    )]
    pub sink_connection: Option<String>,
    #[arg(long, value_name = "DATABASE", help = "The table's database")]
    pub sink_database: Option<String>,
    #[arg(long, value_name = "TABLE", help = "The table")]
    pub sink_table: Option<String>,
    #[arg(
        long,
        value_enum,
        help = "How frames land: append (default), upsert or replace"
    )]
    pub sink_mode: Option<SinkMode>,
    #[arg(
        long,
        value_name = "SECS",
        value_parser = clap::value_parser!(u32).range(10..=900),
        help = "Seconds between commits, 10 to 900 (default 60)"
    )]
    pub commit_seconds: Option<u32>,
    #[arg(
        long,
        value_enum,
        value_name = "ON|OFF",
        help = "Add new columns to the table (default on)"
    )]
    pub add_columns: Option<OnOff>,
    #[arg(
        long,
        value_name = "SQL",
        help = "Upsert only: a predicate naming the partitions it touches"
    )]
    pub partition_hint: Option<String>,
    #[arg(
        long,
        conflicts_with_all = ["sink_connection", "sink_database", "sink_table", "sink_mode", "commit_seconds", "add_columns", "partition_hint"],
        help = "Stop writing a table"
    )]
    pub no_sink: bool,
    #[arg(
        long,
        help = "Apply the settings to the running stream now (restarts it)"
    )]
    pub restart_now: bool,
}

#[derive(Args, Debug)]
pub struct SinkTargetArgs {
    #[arg(long, help = "Lakehouse connection")]
    pub connection: String,
    #[arg(long, help = "Database")]
    pub database: String,
    #[arg(long, help = "Table")]
    pub table: String,
    #[arg(long, value_enum, default_value = "append", help = "Write mode")]
    pub mode: SinkMode,
    #[arg(
        long,
        value_enum,
        value_name = "ON|OFF",
        default_value = "on",
        help = "Add new columns to the table"
    )]
    pub add_columns: OnOff,
}

#[derive(Subcommand, Debug)]
pub enum AlertsAction {
    #[command(about = "The rules, recipients and sender (with the site's defaults)")]
    Get(AlertsTarget),
    #[command(about = "Change rules, recipients or sender", after_help = ALERTS_SET_HELP)]
    Set(AlertsSetArgs),
    #[command(about = "Send a test alert to the recipients")]
    Test {
        #[command(flatten)]
        target: AlertsTarget,
        #[arg(
            long = "recipient",
            value_name = "EMAIL",
            help = "Send to (repeatable; default: the saved recipients)"
        )]
        recipients: Vec<String>,
        #[arg(
            long,
            value_name = "EMAIL",
            help = "Send from (default: the saved sender)"
        )]
        sender: Option<String>,
    },
    #[command(about = "The site's verified sender addresses")]
    Senders {
        #[arg(help = "Dataset id or name")]
        dataset: i64,
    },
}

const ALERTS_SET_HELP: &str = "\
A rule is KIND=on|off with options: kinds failed, needs_attention, \
stale_stats, lag (needs seconds= or records=, and minutes=) and no_records \
(needs minutes=). minutes is 1 to 1440. Kinds left out keep their rule; \
recipients and sender left out keep theirs.

Examples:
  gz datasets streams alerts set 41 --rule lag=on,seconds=60,minutes=5 --rule no_records=off
  gz datasets streams alerts set 41 --stream 41:426f… --recipient ops@example.com --sender alerts@example.com";

#[derive(Args, Debug)]
pub struct AlertsTarget {
    #[arg(help = "Dataset id or name")]
    pub dataset: i64,
    #[arg(
        long,
        value_name = "KEY",
        help = "A live stream's key (default: the always-on stream)"
    )]
    pub stream: Option<String>,
}

#[derive(Args, Debug)]
pub struct AlertsSetArgs {
    #[command(flatten)]
    pub target: AlertsTarget,
    #[arg(
        long = "rule",
        value_name = "KIND=on|off[,…]",
        help = "A rule to change (repeatable)"
    )]
    pub rules: Vec<String>,
    #[arg(
        long = "recipient",
        value_name = "EMAIL",
        help = "Recipients, replacing the saved ones (repeatable, up to 50)"
    )]
    pub recipients: Vec<String>,
    #[arg(
        long,
        value_name = "EMAIL",
        help = "The sender: a verified address (see `alerts senders`)"
    )]
    pub sender: Option<String>,
}
