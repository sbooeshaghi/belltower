use crate::{
    Recorder, Result, Task, Verification, digest,
    lineage::MAX_MEMBERS,
    package::{self, Share},
    verify,
};
use bt_session::PortableSessionBundleExporter;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

pub(crate) fn manifest(path: &Path) -> Result<Task> {
    let task: Task = serde_json::from_slice(&fs::read(path.join("task.json"))?)?;
    if task.version != 1 || task.members.is_empty() || task.members.len() > MAX_MEMBERS {
        return Err("unsupported or oversized task manifest".into());
    }
    let ids: BTreeSet<_> = task.members.iter().map(|m| m.session_id).collect();
    if ids.len() != task.members.len() || !ids.contains(&task.root) {
        return Err("duplicate or missing task root".into());
    }
    for member in &task.members {
        if (member.session_id == task.root) != member.parent.is_none() {
            return Err("invalid task root relationship".into());
        }
        let mut seen = BTreeSet::from([member.session_id]);
        let mut cursor = member.parent;
        while let Some(parent) = cursor {
            if !seen.insert(parent) {
                return Err("cyclic task package".into());
            }
            cursor = task
                .members
                .iter()
                .find(|m| m.session_id == parent)
                .ok_or("missing task parent")?
                .parent;
        }
    }
    Ok(task)
}
pub(crate) fn verify_task(path: &Path, snapshot: String) -> Result<Verification> {
    let task = manifest(path)?;
    let mut events = 0;
    let mut raw = 0;
    for member in &task.members {
        let child = path.join("sessions").join(member.session_id.to_string());
        if child.join("task.json").exists() {
            return Err("nested task packages are not supported".into());
        }
        let report = verify(&child)?;
        if report.session_id != member.session_id {
            return Err("task member identity mismatch".into());
        }
        events += report.event_count;
        raw += report.raw_contents;
    }
    Ok(Verification {
        session_id: task.root,
        bundle_hash: digest(&serde_json::to_vec(&task)?),
        snapshot_hash: Some(snapshot),
        event_count: events,
        raw_contents: raw,
    })
}
impl Recorder {
    pub fn share_task(&self, root: bt_core::SessionId, out: &Path) -> Result<Verification> {
        let task = self.task(root)?;
        let stage = tempfile::tempdir_in(package::parent(out)?)?;
        fs::create_dir(stage.path().join("sessions"))?;
        for member in &task.members {
            self.share(
                member.session_id,
                &stage
                    .path()
                    .join("sessions")
                    .join(member.session_id.to_string()),
            )?;
        }
        fs::write(
            stage.path().join("task.json"),
            serde_json::to_vec_pretty(&task)?,
        )?;
        fs::write(
            stage.path().join("index.html"),
            crate::task_view::render(self, &task)?,
        )?;
        let mut files = BTreeMap::new();
        package::inventory(stage.path(), stage.path(), &mut files)?;
        let snapshot_hash = digest(&serde_json::to_vec(&(1u32, &files))?);
        fs::write(
            stage.path().join("share.json"),
            serde_json::to_vec_pretty(&Share {
                version: 1,
                snapshot_hash,
                files,
            })?,
        )?;
        let report = verify(stage.path())?;
        package::publish(stage, out)?;
        Ok(report)
    }
    pub(crate) fn import_task(&mut self, path: &Path) -> Result<Verification> {
        let report = verify(path)?;
        let temporary = tempfile::tempdir()?;
        let incoming = temporary.path().join("incoming");
        fs::create_dir(&incoming)?;
        let mut files = BTreeMap::new();
        package::inventory(path, path, &mut files)?;
        for name in files
            .keys()
            .map(String::as_str)
            .chain(std::iter::once("share.json"))
        {
            let destination = incoming.join(name);
            fs::create_dir_all(destination.parent().unwrap())?;
            fs::copy(path.join(name), destination)?;
        }
        if verify(&incoming)?.snapshot_hash != report.snapshot_hash {
            return Err("task changed during import".into());
        }
        let task = manifest(&incoming)?;
        let mut probe = Recorder::open(&temporary.path().join("probe.sqlite"))?;
        for member in &task.members {
            probe.import(
                &incoming
                    .join("sessions")
                    .join(member.session_id.to_string()),
            )?;
        }
        if probe.task(task.root)? != task {
            return Err("task graph differs from captured source evidence".into());
        }
        // Preflight every conflict before destination writes. Each session import
        // is atomic; a process interruption between members is resumable.
        for member in &task.members {
            if self.store.load_session(member.session_id)?.is_some() {
                let old = temporary.path().join(member.session_id.to_string());
                self.store
                    .export_session_bundle_directory(member.session_id, &old)?;
                if fs::read(old.join("manifest.json"))?
                    != fs::read(
                        incoming
                            .join("sessions")
                            .join(member.session_id.to_string())
                            .join("trace.bt/manifest.json"),
                    )?
                {
                    return Err(
                        "task conflicts with an existing session; no members imported".into(),
                    );
                }
            }
        }
        for member in &task.members {
            self.import(
                &incoming
                    .join("sessions")
                    .join(member.session_id.to_string()),
            )?;
        }
        Ok(report)
    }
}
