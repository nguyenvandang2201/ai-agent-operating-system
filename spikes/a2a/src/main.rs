//! P0.3: `ra2a` against the official Python SDK, both ways.
//!
//! `spike-a2a serve <port>` serves an echo agent; `spike-a2a call <url>` calls an agent.

use std::future::Future;
use std::pin::Pin;

use anyhow::{Result, bail, ensure};
use futures::StreamExt as _;
use ra2a::client::Client;
use ra2a::server::{AgentExecutor, Event, EventQueue, RequestContext, ServerState, a2a_router};
use ra2a::types::{
    AgentCard, AgentInterface, AgentSkill, GetTaskRequest, Message, Part, SendMessageRequest,
    SendMessageResponse, Task, TaskState, TaskStatus, TransportProtocol,
};

struct Echo;

type Fut<'a> = Pin<Box<dyn Future<Output = ra2a::error::Result<()>> + Send + 'a>>;

impl AgentExecutor for Echo {
    fn execute<'a>(&'a self, ctx: &'a RequestContext, queue: &'a EventQueue) -> Fut<'a> {
        Box::pin(async move {
            let input = ctx
                .message
                .as_ref()
                .and_then(Message::text_content)
                .unwrap_or_default();
            let mut task = Task::new(&ctx.task_id, &ctx.context_id);
            task.status = TaskStatus::new(TaskState::Working);
            queue.send(Event::Task(task.clone()))?;
            task.status = TaskStatus::with_message(
                TaskState::Completed,
                Message::agent(vec![Part::text(format!("Echo: {input}"))]),
            );
            queue.send(Event::Task(task))?;
            Ok(())
        })
    }

    fn cancel<'a>(&'a self, ctx: &'a RequestContext, queue: &'a EventQueue) -> Fut<'a> {
        Box::pin(async move {
            let mut task = Task::new(&ctx.task_id, &ctx.context_id);
            task.status = TaskStatus::new(TaskState::Canceled);
            queue.send(Event::Task(task))?;
            Ok(())
        })
    }
}

async fn serve(port: u16) -> Result<()> {
    let url = format!("http://127.0.0.1:{port}");
    let mut card = AgentCard::new(
        "Echo (Rust)",
        "Echoes messages.",
        vec![AgentInterface::new(
            url,
            TransportProtocol::new(TransportProtocol::JSONRPC),
        )],
    );
    card.capabilities.streaming = Some(true);
    card.skills.push(AgentSkill::new(
        "echo",
        "Echo",
        "Echoes messages",
        vec!["echo".into()],
    ));
    let app = axum::Router::new().merge(a2a_router(ServerState::from_executor(Echo, card)));
    axum::serve(tokio::net::TcpListener::bind(("127.0.0.1", port)).await?, app).await?;
    Ok(())
}

async fn call(url: &str) -> Result<()> {
    let client = Client::from_url(url)?;
    let card = client.get_agent_card().await?;
    println!("card: {}", card.name);
    let request = || SendMessageRequest::new(Message::user(vec![Part::text("hello from rust")]));
    match client.send_message(&request()).await? {
        SendMessageResponse::Task(t) => {
            let text = t
                .status
                .message
                .as_ref()
                .and_then(Message::text_content)
                .unwrap_or_default();
            println!("task {:?}: {text}", t.status.state);
            ensure!(text.contains("hello from rust"));
            let again = client
                .get_task(&GetTaskRequest {
                    id: t.id.clone(),
                    tenant: None,
                    history_length: None,
                })
                .await?;
            println!("get_task: {:?}", again.status.state);
        }
        SendMessageResponse::Message(m) => println!("message: {}", m.text_content().unwrap_or_default()),
    }
    let mut events = client.send_streaming_message(&request()).await?;
    let mut n = 0;
    while let Some(e) = events.next().await {
        e?;
        n += 1;
    }
    println!("streamed events: {n}");
    ensure!(n > 0);
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match (args.get(1).map(String::as_str), args.get(2)) {
        (Some("serve"), Some(port)) => serve(port.parse()?).await,
        (Some("call"), Some(url)) => call(url).await,
        _ => bail!("usage: spike-a2a serve <port> | call <url>"),
    }
}
