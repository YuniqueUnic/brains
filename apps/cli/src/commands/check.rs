//! `bsx check` (issue #14): read-only quality report with stable `--json`
//! output. Exit codes: 0 clean, 10 findings. `--okf` switches to the OKF
//! v0.2 conformance rules of issue #20.

use brains_client::check::run_check;
use brains_client::{ClientResult, Library};

pub(crate) fn check(
    client: &dyn Library,
    prefix: Option<&str>,
    json: bool,
    okf: bool,
) -> ClientResult<i32> {
    let report = if okf {
        brains_client::okf::okf_conformance(client, prefix)?
    } else {
        run_check(client, prefix, &brains_domain::timestamp::today_utc())?
    };
    if json {
        super::print_pretty(&report)?;
    } else {
        for finding in &report.findings {
            println!("{}\t{}\t{}", finding.rule, finding.path, finding.hint);
        }
        eprintln!(
            "checked {} files ({} skipped): {} findings",
            report.checked,
            report.skipped,
            report.findings.len()
        );
    }
    Ok(if report.clean() { 0 } else { 10 })
}
