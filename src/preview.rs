//! Read-only CLI boundary. Only explicit catalog operations may query providers.
use clap::Subcommand;
use std::io::{self, Write};
use zhdpt_jdkm::{
    catalog::Catalog,
    config::{Config, Network},
    host, ownership,
    plan::{Intent, Plan, Planner},
};

#[derive(Subcommand)]
pub enum Request {
    /// Find supported GA releases with verified x64 machine installers.
    Search {
        #[arg(long)]
        major: Option<u32>,
        #[arg(long)]
        vendor: Option<String>,
        /// Explain unavailable offerings and catalog lag.
        #[arg(long)]
        diagnostics: bool,
    },
    /// Add an eligible major. Preview unless --apply is supplied.
    Install {
        major: u32,
        #[arg(long)]
        vendor: Option<String>,
    },
    /// Preview local ownership selection without changing any resources.
    Adopt {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        major: Option<u32>,
        #[arg(long, conflicts_with = "vendor")]
        all: bool,
        #[arg(long)]
        vendor: Option<String>,
        #[arg(long)]
        links: bool,
        #[arg(long)]
        maven: bool,
    },
    /// Patch managed installations within each major. Preview by default.
    Update,
    /// Patch, ensure configured releases and advance an enrolled track.
    Maintain {
        /// Review eligible predecessors individually. Requires interactive confirmation.
        #[arg(long, requires = "apply")]
        retire: bool,
    },
    /// Preview repair of owned integrations using only local evidence.
    Repair,
}

impl Request {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Search { .. } => "search",
            Self::Install { .. } => "install",
            Self::Adopt { .. } => "adopt",
            Self::Maintain { .. } => "maintain",
            Self::Update => "update",
            Self::Repair => "repair",
        }
    }

    pub fn intent(self) -> Intent {
        match self {
            Self::Search {
                major,
                vendor,
                diagnostics,
            } => Intent::Search {
                major,
                vendor,
                diagnostics,
            },
            Self::Install { major, vendor } => Intent::Install { major, vendor },
            Self::Adopt {
                major,
                vendor,
                links,
                maven,
                ..
            } => Intent::Adopt {
                major,
                vendor,
                links,
                maven,
            },
            Self::Maintain { .. } => Intent::Maintain,
            Self::Update => Intent::Update,
            Self::Repair => Intent::Repair,
        }
    }
}

pub fn run(
    req: Request,
    c: &mut Config,
    proxy: Option<String>,
    direct: bool,
    offline: bool,
    json: bool,
) -> Result<u8, (u8, String)> {
    let operation = req.name();
    let intent = req.intent();
    intent.validate(c).map_err(|e| (2, e))?;
    let local = matches!(intent, Intent::Adopt { .. } | Intent::Repair);
    if (local || offline) && (proxy.is_some() || direct) {
        return Err((
            2,
            "Proxy switches require an online catalog operation".into(),
        ));
    }
    if let Some(url) = proxy {
        c.network = Network {
            mode: "proxy".into(),
            url: Some(url),
        };
    } else if direct {
        c.network = Network {
            mode: "direct".into(),
            url: None,
        };
    }
    c.network.validate().map_err(|e| (2, e))?;
    let (snapshot, track, _) = ownership::inventory(c, &host::capture().map_err(|e| (3, e))?);
    let (keys, discover) = intent.queries(c, &snapshot, track.as_ref());
    let online = !(offline || local || keys.is_empty() && discover.is_empty());
    let catalog = if online {
        Catalog::query(c, &snapshot.jdks, keys, &discover, super::now())
    } else {
        Catalog::default()
    };
    let mut plan = Planner {
        config: c,
        snapshot: &snapshot,
        catalog: &catalog,
        now: super::now(),
        enrolled: track.as_ref(),
    }
    .preview(&intent);
    if !matches!(intent, Intent::Search { .. }) {
        plan.warnings
            .extend(snapshot.diagnostics.into_iter().filter(|d| {
                d.code.starts_with("registry.")
                    || d.code.starts_with("inventory.")
                    || d.code.starts_with("ownership.")
                    || d.code.starts_with("retention.")
                    || matches!(intent, Intent::Repair | Intent::Adopt { maven: true, .. })
                        && d.code.starts_with("maven.")
            }));
    }
    let code = if plan.blockers.is_empty() { 0 } else { 3 };
    let mut out = io::stdout().lock();
    let printed = if json {
        let mut report = super::header(operation, code);
        report["mode"] = "preview".into();
        report["network"] = if online {
            c.network.mode.as_str()
        } else {
            "offline"
        }
        .into();
        let fields =
            serde_json::to_value(&plan).map_err(|_| (4, "Cannot encode preview".into()))?;
        if let (Some(r), serde_json::Value::Object(fields)) = (report.as_object_mut(), fields) {
            r.extend(fields);
        }
        writeln!(out, "{report}")
    } else {
        render(&mut out, operation, &plan)
    };
    super::output(printed, code)
}

fn render(out: &mut dyn Write, op: &str, p: &Plan) -> io::Result<()> {
    writeln!(out, "{op} preview (read-only)")?;
    if !p.offers.is_empty() {
        writeln!(
            out,
            "{:<34} {:<16} {:<16} {:<8} GA LICENSE",
            "PACKAGE", "INSTALLED", "AVAILABLE", "LINE"
        )?;
    }
    for e in &p.offers {
        writeln!(
            out,
            "{:<34} {:<16} {:<16} {:<8} {}",
            e.id,
            e.installed.as_deref().unwrap_or("-"),
            e.available,
            if e.lts { "LTS" } else { "feature" },
            e.license.as_deref().unwrap_or("-")
        )?;
    }
    for a in &p.actions {
        write!(
            out,
            "{:<14} {} {}  {}",
            a.kind, a.target.vendor, a.target.major, a.reason
        )?;
        if let Some(to) = &a.to {
            write!(
                out,
                "  {} -> {to}  (home unresolved)",
                a.from.as_deref().unwrap_or("-")
            )?;
        }
        if let Some(path) = &a.path {
            write!(out, "  {path}")?;
        }
        writeln!(out)?;
        for dependency in &a.depends_on {
            writeln!(out, "  - {dependency}")?;
        }
    }
    if let Some(k) = &p.projected_default {
        writeln!(
            out,
            "Projected default after verification  {} {}",
            k.vendor, k.major
        )?;
    }
    for d in &p.warnings {
        writeln!(out, "WARN [{}] {}", d.code, d.message)?;
    }
    for b in &p.blockers {
        writeln!(out, "BLOCK {b}")?;
    }
    writeln!(
        out,
        "{} offers, {} proposed actions, {} blockers. No changes made.",
        p.offers.len(),
        p.actions.len(),
        p.blockers.len()
    )
}
