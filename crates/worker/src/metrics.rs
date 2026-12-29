//! Linux host telemetry. Metrics are never used as authorization.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

fn cpu_times(proc: &Path) -> Result<(u64, u64, u64)> {
    let raw = fs::read_to_string(proc.join("stat"))?;
    let mut lines = raw.lines();
    // Guest time is already counted in user time.
    let fields = lines
        .next()
        .context("Missing CPU sample")?
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(fields.len() >= 5, "Short CPU sample");
    let cores = lines.take_while(|line| line.starts_with("cpu")).count() as u64;
    Ok((fields.iter().sum(), fields[3] + fields[4], cores))
}

pub struct Sampler {
    disk: PathBuf,
    proc: PathBuf,
    previous: (u64, u64, u64),
}

impl Sampler {
    pub fn new(disk: &Path) -> Result<Self> {
        Self::from_proc(disk, Path::new("/proc"))
    }
    fn from_proc(disk: &Path, proc: &Path) -> Result<Self> {
        Ok(Self {
            disk: disk.to_owned(),
            proc: proc.to_owned(),
            previous: cpu_times(proc)?,
        })
    }

    pub fn sample(&mut self) -> Result<Value> {
        let current = cpu_times(&self.proc)?;
        let elapsed = current.0.saturating_sub(self.previous.0);
        let idle = current.1.saturating_sub(self.previous.1);
        self.previous = current;
        let cpu = (elapsed > 0).then(|| {
            (1000. * (1. - idle as f64 / elapsed as f64))
                .clamp(0., 1000.)
                .round()
                / 10.
        });
        let mem = fs::read_to_string(self.proc.join("meminfo"))?;
        let bytes = |key: &str| -> Result<u64> {
            Ok(mem
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .and_then(|line| line.split_whitespace().next())
                .context("Missing memory sample")?
                .parse::<u64>()?
                * 1024)
        };
        let total = bytes("MemTotal:")?;
        let used = total.saturating_sub(bytes("MemAvailable:")?);
        let v = rustix::fs::statvfs(&self.disk)?;
        let disk = [
            (v.f_blocks - v.f_bfree) * v.f_frsize,
            v.f_blocks * v.f_frsize,
        ];
        let load = fs::read_to_string(self.proc.join("loadavg"))?
            .split_whitespace()
            .take(3)
            .map(str::parse::<f64>)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({"cores":current.2,"cpu":cpu,"ram":[used,total],"disk":disk,"load":load}))
    }
}

pub fn encode(sample: &Value) -> Result<Option<String>> {
    if sample.is_null() {
        return Ok(None);
    }
    let exact = ["cpu", "cores", "ram", "disk", "load"];
    ensure!(
        sample.as_object().is_some_and(
            |obj| obj.len() == exact.len() && exact.iter().all(|k| obj.contains_key(*k))
        ),
        "Invalid metric fields"
    );
    let valid = |v: &Value, high: f64| v.as_f64().is_some_and(|x| (0.0..=high).contains(&x));
    ensure!(
        matches!(sample["cores"].as_u64(), Some(1..=65536))
            && (sample["cpu"].is_null() || valid(&sample["cpu"], 100.))
            && sample["load"]
                .as_array()
                .is_some_and(|loads| loads.len() == 3 && loads.iter().all(|v| valid(v, 1e8))),
        "Invalid CPU metrics"
    );
    for key in ["ram", "disk"] {
        let pair = sample[key].as_array().context("Missing resource data")?;
        ensure!(
            pair.len() == 2
                && matches!((pair[0].as_u64(),pair[1].as_u64()),(Some(used),Some(total)) if total>0 && used<=total),
            "Invalid resource counters"
        );
    }
    Ok(Some(sample.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_and_bounded_resources() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::write(
            root.join("stat"),
            "cpu 10 0 0 90 0 0 0 0 9 10\ncpu0 0\ncpu1 0",
        )?;
        fs::write(
            root.join("meminfo"),
            "MemTotal: 1024 kB\nMemAvailable: 600 kB\n",
        )?;
        fs::write(root.join("loadavg"), "1.0 0.9 1.1 3/500 1000")?;
        let mut sampler = Sampler::from_proc(root, root)?;
        fs::write(
            root.join("stat"),
            "cpu 20 0 0 120 0 0 0 0 19 10\ncpu0 0\ncpu1 0",
        )?;
        let sample = sampler.sample()?;
        assert_eq!(sample["cpu"], 25.);
        assert_eq!(sample["cores"], 2);
        assert_eq!(sample["ram"], json!([424 * 1024, 1024 * 1024]));
        assert_eq!(encode(&sample)?, Some(sample.to_string()));
        assert!(sampler.sample()?["cpu"].is_null());
        for (k, v) in [
            ("cores", json!(false)),
            ("cpu", json!(101)),
            ("disk", json!([4, 2])),
            ("ram", json!([0, 0])),
            ("load", json!([])),
            ("extra", json!(1)),
        ] {
            let mut invalid = sample.clone();
            invalid[k] = v;
            assert!(encode(&invalid).is_err());
        }
        Ok(())
    }
}
