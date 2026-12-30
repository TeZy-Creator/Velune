//! The one place where a document changes. People and agents call the same methods; the actor
//! decides what is allowed, what needs approval and what counts as a conflict.
use crate::anim;
use crate::command;
use crate::doc::{Anchor, Document, Kind};
use crate::eval::{Evaluator, Pass};
use crate::select::Select;
use crate::{inspect, io, reference, view};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Human,
    Agent(String),
}

impl Actor {
    fn is_agent(&self) -> bool {
        matches!(self, Actor::Agent(_))
    }
}

/// How freely agents may act. Only people can change it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub mode: Mode,
    /// In auto mode these still ask: delete, bake, files (import, export, save), open (new, open).
    pub ask: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Agents act at once; everything stays undoable.
    #[default]
    Auto,
    /// Every change waits for a person.
    Approve,
    /// Agents may look, not touch.
    ReadOnly,
}

impl Default for Policy {
    fn default() -> Self {
        Self { mode: Mode::Auto, ask: ["open".to_string()].into() }
    }
}

/// One undoable transaction.
#[derive(Clone)]
struct Entry {
    id: u64,
    actor: Actor,
    label: String,
    commands: Vec<Value>,
    time: u64,
    /// Repeated edits with the same key (a slider being dragged) become one entry.
    gesture: Option<String>,
    before: Arc<Document>,
    after: Arc<Document>,
    /// What differs between the two.
    changed: BTreeSet<String>,
}

struct Proposal {
    id: u64,
    actor: Actor,
    label: String,
    method: String,
    params: Value,
    status: &'static str,
    answer: Value,
    /// Result if approved now, for the preview.
    preview: Option<Arc<Document>>,
}

pub struct Session {
    ev: Arc<Evaluator>,
    doc: Arc<Document>,
    /// Grows with every visible change, including undo, proposals and policy.
    pub rev: u64,
    next: u64,
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    proposals: Vec<Proposal>,
    pub policy: Policy,
    /// Who last changed what, and when.
    touched: HashMap<String, (u64, Actor)>,
    /// Revision each agent has last seen.
    seen: HashMap<Actor, u64>,
    path: Option<PathBuf>,
    /// Document as last saved or opened.
    clean: Arc<Document>,
    /// Meshes of recent views, so that the renderer can fetch them by key.
    view: HashMap<String, (view::Shape, u64)>,
    views: u64,
    /// What the UI got last, and at which revision: next time it only needs what changed.
    told: Option<(u64, Arc<Document>)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyArgs {
    commands: Vec<Value>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    gesture: Option<String>,
}

/// Up to this many objects are described in full, and up to this many are listed at all.
const FULL: usize = 60;
const LINES: usize = 400;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneArgs {
    /// Part of an id or name.
    find: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectArgs {
    object: String,
    select: Option<Select>,
    node: Option<String>,
    #[serde(default = "fifty")]
    limit: usize,
    time: Option<f64>,
}
fn fifty() -> usize {
    50
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileArgs {
    path: PathBuf,
    #[serde(default)]
    overwrite: bool,
    /// Import: name of the group or object. Export: only these objects.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    objects: Option<Vec<String>>,
}

fn args<T: DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(if v.is_null() { json!({}) } else { v }).map_err(|e| anyhow!("bad arguments: {e}"))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Default for Session {
    fn default() -> Self {
        let doc = Arc::new(Document::default());
        Self {
            ev: Default::default(),
            clean: doc.clone(),
            doc,
            rev: 1,
            next: 1,
            undo: vec![],
            redo: vec![],
            proposals: vec![],
            policy: Policy::default(),
            touched: HashMap::new(),
            seen: HashMap::new(),
            path: None,
            view: HashMap::new(),
            views: 0,
            told: None,
        }
    }
}

impl Session {
    pub fn doc(&self) -> &Arc<Document> {
        &self.doc
    }

    pub fn evaluator(&self) -> &Arc<Evaluator> {
        &self.ev
    }

    pub fn dirty(&self) -> bool {
        !Arc::ptr_eq(&self.doc, &self.clean) && !self.doc.same(&self.clean)
    }

    /// The single entry point for people and agents.
    pub fn call(&mut self, actor: &Actor, method: &str, params: Value) -> Result<Value> {
        if actor.is_agent()
            && let Some(category) = self.needs_approval(method, &params)?
        {
            return self.propose(actor, method, params, &category);
        }
        self.run(actor, method, params)
    }

    fn run(&mut self, actor: &Actor, method: &str, params: Value) -> Result<Value> {
        let human = !actor.is_agent();
        match method {
            "scene" => self.scene(actor, args(params)?),
            "inspect" => {
                let a: InspectArgs = args(params)?;
                let doc = self.moment(a.time)?;
                let pass = self.ev.pass(&doc)?;
                let v = if a.select.is_some() || a.node.is_some() {
                    inspect::faces(&pass, &a.object, a.node.as_deref(), &a.select.unwrap_or_default(), a.limit.min(500))?
                } else {
                    let mut v = inspect::object(&pass, &a.object)?;
                    let own = |k: &String| anim::owner(k) == Some(a.object.as_str());
                    let tracks: Map<_, _> = self.doc.timeline.tracks.iter().filter(|(k, _)| own(k)).map(|(k, t)| (k.clone(), json!(t))).collect();
                    if !tracks.is_empty() {
                        v["animation"] = tracks.into();
                    }
                    v
                };
                Ok(v)
            }
            "measure" => {
                #[derive(Deserialize)]
                struct A {
                    from: Anchor,
                    to: Anchor,
                    time: Option<f64>,
                }
                let a: A = args(params)?;
                let doc = self.moment(a.time)?;
                let pass = self.ev.pass(&doc)?;
                let mut v = inspect::measure(&pass, &a.from, &a.to)?;
                if let (Some(x), Some(y)) = (&a.from.object, &a.to.object)
                    && x != y
                    && let Ok(o) = inspect::overlap(&pass, x, y)
                {
                    v["overlap_volume"] = o["overlap_volume"].clone();
                }
                Ok(v)
            }
            "validate" => {
                #[derive(Deserialize)]
                struct A {
                    objects: Option<BTreeSet<String>>,
                    time: Option<f64>,
                }
                let a: A = args(params)?;
                a.objects.iter().flatten().try_for_each(|o| self.doc.object(o).map(|_| ()))?;
                inspect::validate(&self.ev.pass(&*self.moment(a.time)?)?, a.objects.as_ref())
            }
            "apply" => self.apply(actor, args(params)?),
            "undo" => self.step(actor, false),
            "redo" => self.step(actor, true),
            "rollback" => {
                #[derive(Deserialize)]
                struct A {
                    to: u64,
                }
                self.rollback(actor, args::<A>(params)?.to)
            }
            "history" => Ok(self.history()),
            "proposal" => {
                let id = params["id"].as_u64().context("id is required")?;
                let p = self.proposals.iter().find(|p| p.id == id).with_context(|| format!("no proposal {id}"))?;
                Ok(json!({"id": id, "status": p.status, "result": p.answer}))
            }
            "guide" => {
                let t = params["topic"].as_str().unwrap_or("start");
                let text = reference::topic(t).with_context(|| format!("no topic, command or op '{t}' (topics: {})", reference::TOPICS.join(", ")))?;
                Ok(json!(text))
            }
            "new" => {
                self.reset(Document::default(), vec![], None);
                Ok(json!({"status": "ok"}))
            }
            "open" => {
                let path = args::<FileArgs>(params)?.path;
                let file = io::project::load(&path, &self.ev)?;
                self.open(file, Some(path.clone()));
                Ok(json!({"status": "opened", "path": path, "objects": self.doc.objects.len(), "undoable": self.undo.len()}))
            }
            "save" => {
                let a: Option<FileArgs> = if params["path"].is_null() { None } else { Some(args(params)?) };
                let overwrite = a.as_ref().is_some_and(|a| a.overwrite);
                let path = a.map(|a| a.path).or_else(|| self.path.clone()).context("path is required: this project has no file yet")?;
                let path = if path.extension().is_none() { path.with_extension("velune") } else { path };
                if path.exists() && self.path.as_ref() != Some(&path) && !overwrite {
                    bail!("{} already exists; pass overwrite:true to replace it", path.display());
                }
                self.save_to(&path)?;
                self.path = Some(path.clone());
                self.clean = self.doc.clone();
                self.rev += 1;
                Ok(json!({"status": "saved", "path": path}))
            }
            "import" => {
                let a: FileArgs = args(params)?;
                let (commands, notes) = io::import(&a.path, a.name, &self.doc, &self.ev)?;
                let label = format!("Import {}", a.path.file_name().unwrap_or_default().to_string_lossy());
                let mut v = self.apply(actor, ApplyArgs { commands, label: Some(label), dry_run: false, gesture: None })?;
                if !notes.is_empty() {
                    v["notes"] = json!(notes);
                }
                Ok(v)
            }
            "export" => {
                let a: FileArgs = args(params)?;
                if a.path.exists() && !a.overwrite {
                    bail!("{} already exists; pass overwrite:true to replace it", a.path.display());
                }
                let r = io::export(&a.path, &self.ev.pass(&self.doc)?, a.objects.as_deref())?;
                Ok(r)
            }
            // What follows belongs to people alone.
            "approve" | "reject" | "policy" | "document" | "view" | "ops" if !human => {
                bail!("'{method}' is reserved for the person in charge")
            }
            "approve" => self.decide(params, true),
            "reject" => self.decide(params, false),
            "policy" => {
                if !params.is_null() {
                    self.policy = args(params)?;
                    self.rev += 1;
                }
                Ok(serde_json::to_value(&self.policy)?)
            }
            "document" => self.document(params["time"].as_f64(), params["since"].as_u64()),
            "view" => self.view(params["proposal"].as_u64(), params["time"].as_f64()),
            "ops" => Ok(reference::ops()),
            _ => bail!("unknown method '{method}'"),
        }
    }

    /// The document at a time of its animation, or at rest.
    pub fn moment(&self, time: Option<f64>) -> Result<Arc<Document>> {
        time.map_or(Ok(self.doc.clone()), |t| Ok(Arc::new(anim::at(&self.doc, &self.ev, t)?)))
    }

    // ---- policy --------------------------------------------------------------------------------

    /// The category of a call that a person has to approve first; an error if agents may only look.
    pub fn needs_approval(&self, method: &str, params: &Value) -> Result<Option<String>> {
        let mut categories: Vec<&str> = match method {
            "apply" if params["dry_run"] == true => return Ok(None),
            "apply" => {
                let cmds = params["commands"].as_array().context("commands must be a list")?;
                cmds.iter().flat_map(command::categories).collect()
            }
            "undo" | "redo" | "rollback" => vec![],
            "import" | "export" | "save" => vec!["files"],
            "new" | "open" => vec!["open"],
            _ => return Ok(None),
        };
        categories.retain(|c| self.policy.ask.contains(*c));
        match self.policy.mode {
            Mode::ReadOnly => bail!("a person has paused agents: you can look, but not change anything now"),
            Mode::Approve => Ok(Some("all changes".into())),
            Mode::Auto => Ok(categories.first().map(|c| c.to_string())),
        }
    }

    fn propose(&mut self, actor: &Actor, method: &str, params: Value, why: &str) -> Result<Value> {
        let mut preview = None;
        let mut summary = Value::Null;
        let mut label = format!("{method} {}", params["path"].as_str().unwrap_or("")).trim().to_string();
        if method == "apply" {
            let mut a: ApplyArgs = args(params.clone())?;
            a.commands.iter_mut().try_for_each(|c| io::image::load_into(c, &self.ev))?;
            label = a.label.clone().unwrap_or_else(|| describe(&a.commands));
            // Refuse broken work now instead of bothering a person with it.
            let doc = self.attempt(actor, &self.doc, &a.commands)?;
            summary = self.report(&doc, &self.doc.diff(&doc))?;
            preview = Some(Arc::new(doc));
        }
        let id = self.next;
        self.next += 1;
        self.rev += 1;
        self.proposals.push(Proposal {
            id,
            actor: actor.clone(),
            label,
            method: method.into(),
            params,
            status: "pending",
            answer: Value::Null,
            preview,
        });
        Ok(json!({"status": "awaiting_approval", "proposal": id, "why": format!("{why} need a person's approval"),
                  "would_change": summary, "next": "nothing has changed yet; ask for the outcome with this proposal id"}))
    }

    fn decide(&mut self, params: Value, yes: bool) -> Result<Value> {
        let id = params["id"].as_u64().context("id is required")?;
        let i = self.proposals.iter().position(|p| p.id == id && p.status == "pending").context("no such pending proposal")?;
        let p = &self.proposals[i];
        let (actor, method, args) = (p.actor.clone(), p.method.clone(), p.params.clone());
        let (status, answer) = if yes {
            // Runs against the current document: the person may have edited since.
            let agent_saw = self.rev;
            self.seen.insert(actor.clone(), agent_saw);
            match self.run(&actor, &method, args) {
                Ok(v) => ("approved", v),
                Err(e) => ("failed", json!({"error": format!("{e:#}")})),
            }
        } else {
            ("rejected", json!({"reason": params["reason"].as_str().unwrap_or("")}))
        };
        let p = self.proposals.iter_mut().find(|p| p.id == id).context("the proposal belonged to the project that was closed")?;
        (p.status, p.answer, p.preview) = (status, answer, None);
        self.rev += 1;
        Ok(json!({"id": id, "status": p.status, "result": p.answer}))
    }

    // ---- transactions --------------------------------------------------------------------------

    /// Runs commands on a copy and checks permissions and geometry. The document itself is not touched.
    fn attempt(&self, actor: &Actor, base: &Arc<Document>, commands: &[Value]) -> Result<Document> {
        if commands.is_empty() {
            bail!("no commands given");
        }
        let mut doc = (**base).clone();
        for (i, c) in commands.iter().enumerate() {
            let name = || format!("command {} ({})", i + 1, c["cmd"].as_str().unwrap_or("?"));
            let c = command::parse(c).with_context(name)?;
            command::apply(&mut doc, &self.ev, c).with_context(name)?;
        }
        if actor.is_agent() {
            self.guard(actor, &doc)?;
        }
        let pass = self.ev.pass(&doc)?;
        let before = self.ev.pass(base)?;
        let calm = base.params == doc.params;
        for (id, o) in &doc.objects {
            // What nobody touched and depends on nothing else is as good or bad as it was.
            if calm && o.parent.is_none() && o.attach.is_none() && base.objects.get(id).is_some_and(|b| Arc::ptr_eq(b, o))
                && !matches!(&o.kind, Kind::Mesh { nodes, .. } if nodes.iter().any(|n| n.op_name() == "object"))
            {
                continue;
            }
            pass.world(id)?;
            let broken = matches!(o.kind, Kind::Mesh { .. }).then(|| pass.object(id).err()).flatten();
            // A person may still work around an object that was already broken.
            if let Some(e) = broken
                && (base.objects.get(id).is_none_or(|b| !Arc::ptr_eq(b, o) && b != o) || before.object(id).is_ok())
            {
                return Err(e);
            }
        }
        if !doc.timeline.tracks.is_empty() {
            let old = &base.timeline.tracks;
            anim::check(&doc, &self.ev, doc.timeline.tracks.iter().filter(|(k, t)| old.get(*k) != Some(t)).map(|x| x.0))?;
        }
        Ok(doc)
    }

    /// Protects what people locked or changed since the agent last looked.
    fn guard(&self, actor: &Actor, after: &Document) -> Result<()> {
        let seen = self.seen.get(actor).copied().unwrap_or(0);
        for key in self.doc.diff(after) {
            if let Some(id) = key.strip_prefix("object:") {
                let old = self.doc.objects.get(id);
                if old.is_some_and(|o| o.locked) {
                    bail!("'{id}' is locked by a person; work around it");
                }
                if after.objects.get(id).is_some_and(|o| o.locked) {
                    bail!("only people can lock objects");
                }
            }
            if let Some(id) = key.strip_prefix("animation:").and_then(anim::owner)
                && self.doc.objects.get(id).is_some_and(|o| o.locked)
            {
                bail!("'{id}' is locked by a person; work around it");
            }
            if let Some((rev, by)) = self.touched.get(&key)
                && *rev > seen
                && by != actor
            {
                bail!("{key} was changed by {} since you last looked. Call scene (and inspect), then adapt your edit", who(by));
            }
        }
        Ok(())
    }

    /// What to compute before taking the session lock, so that heavy geometry does not make others wait.
    pub fn plan(&self, method: &str, params: &Value) -> Option<(Arc<Evaluator>, Arc<Document>, Vec<Value>)> {
        let commands = params["commands"].as_array().filter(|_| method == "apply")?;
        let continues = !params["gesture"].is_null() && self.undo.last().is_some_and(|e| e.gesture.as_deref() == params["gesture"].as_str());
        let base = if continues { &self.undo.last()?.before } else { &self.doc };
        Some((self.ev.clone(), base.clone(), commands.clone()))
    }

    fn apply(&mut self, actor: &Actor, mut a: ApplyArgs) -> Result<Value> {
        a.commands.iter_mut().try_for_each(|c| io::image::load_into(c, &self.ev))?;
        // A continuing gesture replaces its previous step instead of stacking on it.
        let continues = a.gesture.is_some()
            && self.redo.is_empty()
            && self.undo.last().is_some_and(|e| e.gesture == a.gesture && e.actor == *actor);
        let base = if continues { self.undo.last().unwrap().before.clone() } else { self.doc.clone() };
        let after = Arc::new(self.attempt(actor, &base, &a.commands)?);
        let changed = self.doc.diff(&after);
        let report = if actor.is_agent() || a.dry_run { self.report(&after, &changed)? } else { Value::Null };
        if a.dry_run {
            return Ok(json!({"status": "dry_run", "changed": changed, "objects": report}));
        }
        if changed.is_empty() && !continues {
            return Ok(json!({"status": "unchanged", "rev": self.rev}));
        }
        let id = if continues { self.undo.pop().unwrap().id } else { self.next };
        self.next = self.next.max(id + 1);
        self.undo.push(Entry {
            id,
            actor: actor.clone(),
            label: a.label.unwrap_or_else(|| describe(&a.commands)),
            commands: a.commands,
            time: now(),
            gesture: a.gesture,
            changed: base.diff(&after),
            before: base,
            after: after.clone(),
        });
        self.redo.clear();
        self.set(actor, after);
        let mut out = json!({"status": "applied", "transaction": id, "rev": self.rev, "changed": changed});
        // An agent knows what it just made: a long list of names only costs it time to read.
        if actor.is_agent() && changed.len() > 40 {
            out["changed"] = json!(changed.iter().take(12).collect::<Vec<_>>());
            out["changed_in_all"] = json!(changed.len());
        }
        if !report.is_null() {
            out["objects"] = report;
        }
        Ok(out)
    }

    fn set(&mut self, actor: &Actor, doc: Arc<Document>) {
        self.rev += 1;
        for key in self.doc.diff(&doc) {
            self.touched.insert(key, (self.rev, actor.clone()));
        }
        // Changes by others that this agent has not seen yet must stay unseen.
        let unseen = |seen: u64| self.touched.values().any(|(r, by)| *r > seen && by != actor);
        if let Some(s) = self.seen.get(actor).copied()
            && !unseen(s)
        {
            self.seen.insert(actor.clone(), self.rev);
        }
        self.doc = doc;
    }

    /// Facts and problems of the objects behind a set of changes.
    fn report(&self, doc: &Document, changed: &BTreeSet<String>) -> Result<Value> {
        let pass = self.ev.pass(doc)?;
        let mut out = vec![];
        let ids: Vec<&str> = changed.iter().filter_map(|k| k.strip_prefix("object:")).filter(|id| doc.objects.contains_key(*id)).collect();
        // The first dozen in full; of the others only what is wrong with them.
        for (i, id) in ids.iter().take(1000).enumerate() {
            let mut v = if i < 12 { inspect::brief(&pass, id)? } else { json!({"id": id}) };
            if let Ok(found) = pass.object(id) {
                let issues = [pass.facts(&found).issues.clone(), inspect::recipe_issues(&pass, id)].concat();
                if !issues.is_empty() {
                    v["problems"] = json!(issues);
                }
            }
            if i < 12 || v.get("problems").is_some() {
                out.push(v);
            }
        }
        Ok(json!(out))
    }

    fn step(&mut self, actor: &Actor, redo: bool) -> Result<Value> {
        let from = if redo { &self.redo } else { &self.undo };
        let e = from.last().cloned().with_context(|| format!("nothing to {}", if redo { "redo" } else { "undo" }))?;
        let to = if redo { &e.after } else { &e.before };
        if actor.is_agent() {
            if e.actor != *actor {
                bail!("the last change ('{}') was made by {}; agents only undo their own work", e.label, who(&e.actor));
            }
            self.guard(actor, to)?;
        }
        let to = to.clone();
        if redo {
            self.undo.extend(self.redo.pop());
        } else {
            self.redo.extend(self.undo.pop());
        }
        self.set(actor, to);
        Ok(json!({"status": if redo { "redone" } else { "undone" }, "transaction": e.id, "label": e.label, "rev": self.rev}))
    }

    /// Goes back to the state right after transaction `to` (0 = the beginning).
    fn rollback(&mut self, actor: &Actor, to: u64) -> Result<Value> {
        if to != 0 && !self.undo.iter().any(|e| e.id == to) {
            bail!("no transaction {to} in the history");
        }
        let later: Vec<_> = self.undo.iter().rev().take_while(|e| e.id != to).collect();
        if let Some(e) = later.iter().find(|e| actor.is_agent() && e.actor != *actor) {
            bail!("transaction {} ('{}') was made by {}; agents only roll back their own work", e.id, e.label, who(&e.actor));
        }
        let n = later.len();
        for _ in 0..n {
            self.step(actor, false)?;
        }
        Ok(json!({"status": "rolled_back", "undone": n, "rev": self.rev}))
    }

    // ---- reading -------------------------------------------------------------------------------

    fn scene(&mut self, actor: &Actor, a: SceneArgs) -> Result<Value> {
        let seen = self.seen.insert(actor.clone(), self.rev).unwrap_or(0);
        let mut news: Vec<_> = self.touched.iter().filter(|(_, (r, by))| *r > seen && by != actor).collect();
        news.sort_by_key(|(k, (r, _))| (*r, *k));
        let news: Vec<_> = news.iter().map(|(k, (_, by))| format!("{k} by {}", who(by))).collect();
        let pass = self.ev.pass(&self.doc)?;
        let wanted: Vec<&String> = self.doc.objects.iter()
            .filter(|(id, o)| a.find.as_ref().is_none_or(|f| id.contains(f.as_str()) || o.name.contains(f.as_str())))
            .map(|(id, _)| id).collect();
        // Reading costs an agent more time than anything else here, so long lists get short lines.
        let short = wanted.len() > FULL;
        let line = |id: &&String| if short { inspect::line(&pass, id).map(Value::from) } else { inspect::brief(&pass, id) };
        let objects = wanted.iter().take(LINES).map(line).collect::<Result<Vec<_>>>()?;
        let materials: Map<String, Value> = self.doc.materials.iter().map(|(k, m)| (k.clone(), changes(m))).collect();
        let environment = changes(&self.doc.environment);
        let mut v = json!({"rev": self.rev, "file": self.path, "unsaved": self.dirty(), "policy": self.policy,
                           "params": self.doc.params, "materials": materials, "environment": environment,
                           "objects": objects});
        if wanted.len() > LINES {
            v["more"] = json!(format!("{} more objects; pass find with part of an id to see others", wanted.len() - LINES));
        } else if short {
            v["note"] = json!("short lines because there are many objects; pass find with part of an id, or use inspect, for all facts");
        }
        if self.doc.timeline.duration > 0.0 {
            v["timeline"] = inspect::timeline(&self.doc);
        }
        if !news.is_empty() && actor.is_agent() {
            v["changed_since_you_looked"] = json!(news);
        }
        Ok(v)
    }

    fn history(&self) -> Value {
        let row = |e: &Entry| {
            json!({"id": e.id, "by": e.actor, "label": e.label, "time": e.time, "changed": e.changed,
                   "commands": e.commands.len()})
        };
        let pending = self.proposals.iter().filter(|p| p.status == "pending");
        let pending: Vec<_> = pending
            .map(|p| {
                let changed = p.preview.as_ref().map(|d| self.doc.diff(d));
                json!({"id": p.id, "by": p.actor, "label": p.label, "method": p.method, "params": p.params, "changed": changed})
            })
            .collect();
        json!({"done": self.undo.iter().map(row).collect::<Vec<_>>(),
               "undone": self.redo.iter().rev().map(row).collect::<Vec<_>>(), "proposals": pending})
    }

    /// Everything the desktop UI shows besides the 3D view. For a UI that knows revision `since` the document holds
    /// only the objects that changed, and `gone` names those that are no more.
    fn document(&mut self, time: Option<f64>, since: Option<u64>) -> Result<Value> {
        let mut doc = (*self.moment(time)?).clone();
        let mut gone = None;
        if time.is_none() {
            let old = self.told.replace((self.rev, self.doc.clone())).filter(|t| Some(t.0) == since);
            if let Some((_, old)) = old {
                gone = Some(old.objects.keys().filter(|k| !doc.objects.contains_key(*k)).cloned().collect::<Vec<_>>());
                doc.objects.retain(|k, o| old.objects.get(k).is_none_or(|x| !Arc::ptr_eq(x, o)));
            }
        }
        if !self.doc.params.contains_key("t") {
            doc.params.remove("t");
        }
        // At a time the values are those of the moment, but the tracks stay editable.
        doc.timeline = self.doc.timeline.clone();
        let mut v = json!({"rev": self.rev, "document": doc, "history": self.history(), "policy": self.policy,
                           "file": self.path, "unsaved": self.dirty()});
        if let Some(gone) = gone {
            v["gone"] = json!(gone);
        }
        Ok(v)
    }

    /// Scene for the renderer, at rest or at a time. With a proposal id: its result, changed objects marked as ghosts.
    pub fn view(&mut self, proposal: Option<u64>, time: Option<f64>) -> Result<Value> {
        let ev = self.ev.clone();
        let mut doc = match proposal {
            Some(id) => {
                let p = self.proposals.iter().find(|p| p.id == id).context("no such proposal")?;
                p.preview.clone().context("this proposal has no preview")?
            }
            None => self.doc.clone(),
        };
        let whole = doc.clone();
        if let Some(t) = time {
            doc = Arc::new(anim::at(&doc, &ev, t)?);
        }
        let pass = ev.pass(&doc)?;
        // Compares what is seen, because a parameter or parent can change objects nobody named.
        let now = ev.pass(&self.doc)?;
        let moved = |id: &str, key: &str, m: glam::DAffine3| {
            proposal.is_some()
                && !(now.object(id).is_ok_and(|o| format!("{:016x}", o.0) == key || !doc.objects[id].rig.is_empty())
                    && now.world(id).is_ok_and(|w| w == m))
        };
        let (mut v, shapes) = view::scene(&pass, &moved)?;
        v["rev"] = json!(self.rev);
        v["time"] = json!(time);
        if let Some(t) = time {
            view::trails(&ev, &whole, t, &mut v)?;
        }
        self.show(shapes);
        Ok(v)
    }

    /// Keeps the meshes of the last views for the renderer to fetch.
    pub fn show(&mut self, shapes: view::Shapes) {
        self.views += 1;
        self.view.extend(shapes.into_iter().map(|(k, s)| (k, (s, self.views))));
        let recent = self.views.saturating_sub(16);
        self.view.retain(|_, (_, used)| *used > recent);
    }

    pub fn mesh(&self, key: &str) -> Option<view::Shape> {
        self.view.get(key).map(|v| v.0.clone())
    }

    // ---- files ---------------------------------------------------------------------------------

    fn reset(&mut self, doc: Document, undo: Vec<Entry>, path: Option<PathBuf>) {
        // Proposal ids keep growing so that an agent never mistakes an old answer for a new one.
        let next = self.next.max(undo.iter().map(|e| e.id + 1).max().unwrap_or(1));
        let doc = Arc::new(doc);
        *self = Session {
            ev: self.ev.clone(),
            rev: self.rev + 1,
            next,
            undo,
            policy: self.policy.clone(),
            clean: doc.clone(),
            doc,
            path,
            ..Default::default()
        };
    }

    fn open(&mut self, file: io::project::File, path: Option<PathBuf>) {
        let undo = self.replay(&file).unwrap_or_default();
        self.reset(file.document, undo, path);
    }

    /// Rebuilds the undo history by running the recorded commands again.
    /// Any difference to the saved document means the history cannot be trusted, so it is dropped.
    fn replay(&self, file: &io::project::File) -> Option<Vec<Entry>> {
        let mut doc = Arc::new(file.base.clone());
        let mut out = vec![];
        for (i, r) in file.history.iter().enumerate() {
            let mut next = (*doc).clone();
            for c in &r.commands {
                command::apply(&mut next, &self.ev, command::parse(c).ok()?).ok()?;
            }
            let after = Arc::new(next);
            out.push(Entry {
                id: i as u64 + 1,
                actor: r.by.clone(),
                label: r.label.clone(),
                commands: r.commands.clone(),
                time: r.time,
                gesture: None,
                changed: doc.diff(&after),
                before: doc,
                after: after.clone(),
            });
            doc = after;
        }
        doc.same(&file.document).then_some(out)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let history = self.undo.iter().map(|e| io::project::Record {
            by: e.actor.clone(),
            label: e.label.clone(),
            time: e.time,
            commands: e.commands.clone(),
        });
        let base = self.undo.first().map_or(&self.doc, |e| &e.before);
        io::project::save(path, &self.doc, base, history.collect(), &self.ev)
    }

    /// Opens an example that came with the program: a new project without a file.
    pub fn open_example(&mut self, bytes: &[u8]) -> Result<()> {
        let file = io::project::read(bytes, &self.ev)?;
        self.open(file, None);
        Ok(())
    }

    /// Opens an autosave without making it the project's file: saving must ask where to.
    pub fn recover(&mut self, path: &Path) -> Result<()> {
        let file = io::project::load(path, &self.ev)?;
        self.open(file, None);
        self.clean = Arc::new(Document::default());
        Ok(())
    }

    pub fn pass(&self) -> Result<Pass<'_>> {
        self.ev.pass(&self.doc)
    }
}

/// Only what differs from the defaults: short to read, complete in meaning.
pub fn changes<T: Serialize + Default>(v: &T) -> Value {
    let (Ok(Value::Object(v)), Ok(d)) = (serde_json::to_value(v), serde_json::to_value(T::default())) else { return Value::Null };
    v.into_iter().filter(|(k, x)| d.get(k) != Some(x)).collect::<Map<_, _>>().into()
}

/// Runs commands on a throw-away copy, only to fill the cache.
pub fn rehearse((ev, old, mut commands): (Arc<Evaluator>, Arc<Document>, Vec<Value>), actor: &Actor) {
    let mut doc = (*old).clone();
    for c in &mut commands {
        let run = io::image::load_into(c, &ev).and_then(|_| command::apply(&mut doc, &ev, command::parse(c)?));
        if run.is_err() {
            return; // the real run reports it
        }
    }
    crate::eval::warm(&ev, &doc, Some(&old), actor.is_agent(), rayon::current_num_threads());
}

fn who(a: &Actor) -> String {
    match a {
        Actor::Human => "a person".into(),
        Actor::Agent(n) => format!("agent {n}"),
    }
}

/// A readable label when the caller gives none.
fn describe(commands: &[Value]) -> String {
    let Some(c) = commands.first() else { return "Nothing".into() };
    let verb = c["cmd"].as_str().unwrap_or("change").replace('_', " ");
    let what = ["name", "id", "object"].iter().find_map(|k| c[*k].as_str()).unwrap_or("");
    let step = c["node"].as_str().or(c["node"]["op"].as_str()).unwrap_or("");
    let more = if commands.len() > 1 { format!(" +{}", commands.len() - 1) } else { String::new() };
    let text = [verb.as_str(), step, what].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    format!("{first}{}{more}", chars.as_str())
}

