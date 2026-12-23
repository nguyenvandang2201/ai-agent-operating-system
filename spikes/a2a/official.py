"""The other side of the A2A spike, on the official Python SDK (a2a-sdk).

official.py serve <port>   an echo agent
official.py call <url>     calls an agent and checks the echo
"""
import asyncio
import sys

import uvicorn
from a2a.client import ClientConfig, ClientFactory
from a2a.helpers.proto_helpers import get_message_text, new_text_message, new_task_from_user_message
from a2a.server.agent_execution import AgentExecutor
from a2a.server.request_handlers import DefaultRequestHandler
from a2a.server.routes import create_agent_card_routes, create_jsonrpc_routes
from a2a.server.tasks import InMemoryTaskStore, TaskUpdater
from a2a.types.a2a_pb2 import (AgentCapabilities, AgentCard, AgentInterface, AgentSkill, GetTaskRequest, Role,
                               SendMessageRequest, TaskState)
from starlette.applications import Starlette


class Echo(AgentExecutor):
    async def execute(self, context, event_queue):
        task = context.current_task or new_task_from_user_message(context.message)
        await event_queue.enqueue_event(task)
        updater = TaskUpdater(event_queue, task.id, task.context_id)
        await updater.start_work()
        await updater.complete(message=new_text_message("Echo: " + context.get_user_input()))

    async def cancel(self, context, event_queue):
        await TaskUpdater(event_queue, context.task_id, context.context_id).cancel()


def serve(port):
    card = AgentCard(
        name="Echo (official Python SDK)", description="Echoes messages.", version="1.0.0",
        default_input_modes=["text/plain"], default_output_modes=["text/plain"],
        capabilities=AgentCapabilities(streaming=True),
        supported_interfaces=[AgentInterface(url=f"http://127.0.0.1:{port}/", protocol_binding="JSONRPC", protocol_version="1.0")],
        skills=[AgentSkill(id="echo", name="Echo", description="Echoes", tags=["echo"])])
    handler = DefaultRequestHandler(agent_executor=Echo(), task_store=InMemoryTaskStore(), agent_card=card)
    app = Starlette(routes=[*create_agent_card_routes(card), *create_jsonrpc_routes(handler, "/")])
    uvicorn.run(app, host="127.0.0.1", port=port, log_level="error")


async def call(url):
    for streaming in (False, True):
        client = await ClientFactory(ClientConfig(streaming=streaming)).create_from_url(url)
        message = new_text_message("hello from python", role=Role.ROLE_USER)
        events, task_id, text = 0, None, ""
        async for r in client.send_message(SendMessageRequest(message=message)):
            events += 1
            for status in ([r.task.status] if r.HasField("task") else []) + ([r.status_update.status] if r.HasField("status_update") else []):
                if status.state == TaskState.TASK_STATE_COMPLETED:
                    text = get_message_text(status.message)
            task_id = r.task.id if r.HasField("task") else task_id
        print(f"streaming={streaming}: {events} events, reply: {text!r}")
        assert "hello from python" in text
        got = await client.get_task(GetTaskRequest(id=task_id))
        assert got.status.state == TaskState.TASK_STATE_COMPLETED
        await client.close()


if sys.argv[1] == "serve":
    serve(int(sys.argv[2]))
else:
    asyncio.run(call(sys.argv[2]))
