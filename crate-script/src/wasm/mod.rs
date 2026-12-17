use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

use crate::{
    Error, ExecutionHandle, Executor, Limits, RedexSnapshot, Result,
    engine::{ExecutionEvent, ScriptExtracted},
};
use async_trait::async_trait;
use common::v1::types::{
    DeployId, EvalId, RedexId,
    redex::{
        Eval, EvalInput, EvalOutcome,
        metadata::{License, RedexMetadata, Semver},
    },
    util::Time,
};
use futures::{FutureExt, future::Shared};
use tokio::sync::{broadcast, oneshot};
use tracing::error;
use wasmtime::{
    Config, Engine, Store, UpdateDeadline,
    component::{Component, HasSelf, Linker, ResourceTable},
};

mod glue;
mod wit;

pub struct WasmManager {
    limits: Limits,
    engine: Engine,
}

/// host-specific wasm state
struct WasmState {
    _table: ResourceTable,
    redex_id: RedexId,
    sender: broadcast::Sender<Arc<ExecutionEvent>>,
}

/// executes a wasm script
pub struct WasmExecutor {
    engine: Engine,
    component: Component,
    linker: Arc<Linker<WasmState>>,
    redex_id: RedexId,
    deploy_id: DeployId,
    limits: Limits,
}

/// a handle to a live wasm execution
pub struct WasmHandle {
    run: Arc<Eval>,
    engine: Engine,
    stop_signal: Arc<AtomicBool>,
    events: broadcast::Receiver<Arc<ExecutionEvent>>,
    ext_recv: Shared<oneshot::Receiver<ScriptExtracted>>,
    term_recv: Shared<oneshot::Receiver<EvalOutcome>>,
}

impl WasmManager {
    pub fn new(limits: Limits) -> Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        config.epoch_interruption(true);

        let engine = Engine::new(&config)?;
        Ok(Self { limits, engine })
    }

    /// load a wasm script from a frozen snapshot
    pub async fn load(
        &self,
        redex_id: RedexId,
        deploy_id: DeployId,
        snapshot: RedexSnapshot,
    ) -> Result<WasmExecutor> {
        let module_bytes = snapshot.entrypoint_bytes().ok_or_else(|| {
            Error::MissingEntrypoint(format!(
                "entrypoint inode {} not found",
                snapshot.entrypoint
            ))
        })?;
        let component = Component::new(&self.engine, module_bytes)?;
        let mut linker = Linker::new(&self.engine);

        wit::ScriptWorld::add_to_linker::<_, HasSelf<_>>(&mut linker, |state: &mut WasmState| {
            state
        })?;

        Ok(WasmExecutor {
            engine: self.engine.clone(),
            component,
            linker: Arc::new(linker),
            redex_id,
            deploy_id,
            limits: self.limits.clone(),
        })
    }
}

#[async_trait]
impl Executor for WasmExecutor {
    /// spawn this script
    async fn spawn(&self, input: EvalInput, eval_id: EvalId) -> Result<Box<dyn ExecutionHandle>> {
        let (events_tx, events_rx) = broadcast::channel(1024);
        let (ext_tx, ext_rx) = oneshot::channel();
        let (term_tx, term_rx) = oneshot::channel();

        let redex_id = self.redex_id;
        let deploy_id = self.deploy_id;
        let created_at = Time::now_utc();
        let run = Arc::new(Eval {
            id: eval_id,
            redex_id,
            deploy_id,
            created_at,
            started_at: None,
            result: None,
            input: input.clone().into(),
        });

        let stop_signal = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let engine = self.engine.clone();
        let max_wall = self.limits.max_cpu_wall;
        let state = WasmState {
            _table: ResourceTable::new(),
            sender: events_tx.clone(),
            redex_id,
        };
        let mut store = Store::new(&engine, state);
        store.set_epoch_deadline(1);
        let cb_stop = stop_signal.clone();
        let cb_timeout = timed_out.clone();
        let started_at = Instant::now();
        store.epoch_deadline_callback(move |_store| {
            if cb_stop.load(Ordering::Acquire) {
                return Err(wasmtime::Error::msg("wasm execution stopped"));
            }
            if started_at.elapsed() >= max_wall {
                cb_timeout.store(true, Ordering::Release);
                return Err(wasmtime::Error::msg("wasm wall time limit exceeded"));
            }
            Ok(UpdateDeadline::Continue(1))
        });

        let linker = self.linker.clone();
        let component = self.component.clone();
        let task_stop = stop_signal.clone();
        let task_timeout = timed_out.clone();
        let watchdog_engine = engine.clone();
        let watchdog_done = Arc::new(AtomicBool::new(false));
        let watchdog_done_task = watchdog_done.clone();
        let watchdog = tokio::spawn(async move {
            tokio::time::sleep(max_wall).await;
            if !watchdog_done_task.load(Ordering::Acquire) {
                watchdog_engine.increment_epoch();
            }
        });

        tokio::task::spawn_blocking(move || {
            let _ = events_tx.send(Arc::new(ExecutionEvent::Started));

            let result: wasmtime::Result<()> = (|| {
                if task_stop.load(Ordering::Acquire) {
                    return Err(wasmtime::Error::msg("wasm execution stopped"));
                }

                let bindings = wit::ScriptWorld::instantiate(&mut store, &component, &linker)
                    .map_err(|e| {
                        error!(?e, "Wasm instantiation failed");
                        e
                    })?;

                let metadata = bindings.call_get_metadata(&mut store).map_err(|e| {
                    if !task_stop.load(Ordering::Acquire) && !task_timeout.load(Ordering::Acquire) {
                        error!(?e, "Wasm get_metadata failed");
                    }
                    e
                })?;
                let extracted = ScriptExtracted {
                    metadata: RedexMetadata {
                        name: metadata.name,
                        description: metadata.description,
                        version: metadata.version.map(Semver),
                        license: metadata.license.map(License),
                        homepage_url: None,
                        authors: vec![],
                        origin: None,
                    },
                    inputs: vec![],
                };

                let _ = ext_tx.send(extracted);

                if task_stop.load(Ordering::Acquire) {
                    return Err(wasmtime::Error::msg("wasm execution stopped"));
                }

                match input {
                    EvalInput::Extraction => {}
                    EvalInput::Http { request } => {
                        let res = bindings
                            .call_handle_http(&mut store, "no_id?", &request.into())
                            .map_err(|e| {
                                if !task_stop.load(Ordering::Acquire)
                                    && !task_timeout.load(Ordering::Acquire)
                                {
                                    error!(?e, "Wasm handle_http failed");
                                }
                                e
                            })?;
                        let _ = events_tx.send(Arc::new(ExecutionEvent::HttpResponse(res.into())));
                    }
                    EvalInput::Manual { id, .. } => {
                        bindings.call_handle_trigger(&mut store, &id).map_err(|e| {
                            if !task_stop.load(Ordering::Acquire)
                                && !task_timeout.load(Ordering::Acquire)
                            {
                                error!(?e, "Wasm handle_trigger failed");
                            }
                            e
                        })?;
                    }
                    EvalInput::Event { .. } => {
                        let err = wasmtime::Error::msg("not yet implemented");
                        error!(?err, "Wasm event handling failed");
                        return Err(err);
                    }
                }

                Ok(())
            })();

            watchdog_done.store(true, Ordering::Release);
            watchdog.abort();

            let outcome = if result.is_ok() {
                EvalOutcome::Succeeded
            } else if task_stop.load(Ordering::Acquire) {
                EvalOutcome::Killed
            } else if task_timeout.load(Ordering::Acquire) {
                EvalOutcome::Timeout
            } else {
                EvalOutcome::Crashed
            };

            let _ = events_tx.send(Arc::new(ExecutionEvent::Finished(outcome)));
            let _ = term_tx.send(outcome);
        });

        Ok(Box::new(WasmHandle {
            run,
            engine,
            stop_signal,
            events: events_rx,
            ext_recv: ext_rx.shared(),
            term_recv: term_rx.shared(),
        }))
    }
}

#[async_trait]
impl ExecutionHandle for WasmHandle {
    fn eval(&self) -> &Eval {
        &*self.run
    }

    fn stop(&self) {
        self.stop_signal.store(true, Ordering::Release);
        self.engine.increment_epoch();
    }

    async fn poll(&mut self) -> Result<Arc<ExecutionEvent>> {
        self.events.recv().await.map_err(|e| match e {
            broadcast::error::RecvError::Lagged(skipped) => Error::BroadcastLagged(skipped),
            broadcast::error::RecvError::Closed => Error::BroadcastRecv(e.to_string()),
        })
    }

    async fn done(&self) -> Result<ScriptExtracted> {
        self.ext_recv
            .clone()
            .await
            .map_err(|e| Error::OneshotRecv(e.to_string()))
    }

    async fn terminated(&self) -> Result<EvalOutcome> {
        self.term_recv
            .clone()
            .await
            .map_err(|e| Error::OneshotRecv(e.to_string()))
    }

    fn clone_box(&self) -> Box<dyn ExecutionHandle> {
        Box::new(WasmHandle {
            run: self.run.clone(),
            engine: self.engine.clone(),
            stop_signal: self.stop_signal.clone(),
            events: self.events.resubscribe(),
            ext_recv: self.ext_recv.clone(),
            term_recv: self.term_recv.clone(),
        })
    }
}
