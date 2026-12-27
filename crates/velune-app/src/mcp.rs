//! MCP server: the same tools over stdio and HTTP.
use crate::app::{App, home};
use crate::tools;
use anyhow::{Context, Result};
use rmcp::model::*;
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone)]
pub struct Server {
    pub app: Arc<App>,
    /// stdio only: join the running desktop app if there is one.
    pub join: bool,
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut s = ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(tools::INSTRUCTIONS);
        s.server_info = Implementation::new("velune", env!("CARGO_PKG_VERSION"));
        s
    }

    async fn list_tools(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        let tool = |(name, about, schema): (&'static str, String, Value)| {
            let Value::Object(schema) = schema else { unreachable!() };
            Tool::new(name, about, schema)
        };
        Ok(ListToolsResult { tools: tools::list().into_iter().map(tool).collect(), ..Default::default() })
    }

    async fn call_tool(&self, r: CallToolRequestParams, ctx: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let agent = ctx.client_info().map_or_else(|| "agent".into(), |c| c.name);
        let args = r.arguments.map_or(Value::Null, Value::Object);
        // Mistakes in a call are answered as text so that the agent can correct itself.
        let out = match self.route(&agent, &r.name, args).await {
            Ok(blocks) => serde_json::from_value(blocks).map(CallToolResult::success),
            Err(e) => Ok(CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])),
        };
        out.map(Into::into).map_err(|e| ErrorData::internal_error(e.to_string(), None))
    }
}

impl Server {
    async fn route(&self, agent: &str, name: &str, args: Value) -> Result<Value> {
        // Once work exists in this process it stays here; switching would split the project in two.
        if self.join && self.app.session().doc().objects.is_empty() {
            let (agent, name, args) = (agent.to_string(), name.to_string(), args.clone());
            if let Some(r) = tokio::task::spawn_blocking(move || remote(&agent, &name, &args)).await? {
                return r;
            }
        }
        tools::call(self.app.clone(), agent, name, args).await
    }
}

/// Asks the running app. None if there is none.
fn remote(agent: &str, name: &str, args: &Value) -> Option<Result<Value>> {
    let note: Value = serde_json::from_slice(&std::fs::read(home().ok()?.join("instance.json")).ok()?).ok()?;
    let base = format!("http://127.0.0.1:{}", note["port"]);
    // The note outlives a crashed app, so check that somebody answers before relying on it.
    ureq::get(format!("{base}/ping")).config().timeout_global(Some(std::time::Duration::from_millis(500))).build().call().ok()?;
    let ask = || -> Result<Value> {
        let mut r = ureq::post(format!("{base}/agent"))
            .header("Authorization", format!("Bearer {}", note["token"].as_str().unwrap_or("")))
            .config()
            .http_status_as_error(false)
            .build()
            .send_json(json!({"agent": agent, "tool": name, "args": args}))
            .context("the Velune app stopped answering")?;
        // Pictures are larger than the default body limit.
        let v: Value = r.body_mut().with_config().limit(200 << 20).read_json()?;
        match v["error"].as_str() {
            Some(e) => anyhow::bail!("{e}"),
            None => Ok(v["content"].clone()),
        }
    };
    Some(ask())
}

/// Makes one small part and looks at it, for nobody. The first of everything is slow (code comes from the disk,
/// threads start), and while the agent reads the list of tools there is time for that.
fn practise() {
    let app = App::default();
    let part = json!({"commands": [{"cmd": "add_object", "id": "a", "nodes": [{"id": "b", "op": "box", "size": [1, 1, 1]}, {"id": "c", "op": "cylinder", "radius": 0.2, "height": 2},
        {"op": "boolean", "mode": "difference", "inputs": ["b", "c"]}, {"op": "bevel", "select": {"side": "top"}, "width": 0.01}]}]});
    let _ = app.call(&velune_core::session::Actor::Agent("practice".into()), "apply", part);
    let _ = tools::render(&app, json!({"width": 64, "height": 64}));
}

pub async fn stdio(app: Arc<App>, headless: bool) -> Result<()> {
    std::thread::spawn(practise);
    let s = Server { app, join: !headless }.serve(rmcp::transport::stdio()).await?;
    s.waiting().await?;
    Ok(())
}
