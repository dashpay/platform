use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tracing::{Event, Span, Subscriber};
use tracing_subscriber::{layer::Context, registry::LookupSpan, Layer, Registry};

#[derive(Default, Clone)]
pub(crate) struct CaseLogs(Arc<Mutex<VecDeque<String>>>);
impl CaseLogs {
    pub fn span(&self, name: &str) -> Span {
        let span = tracing::info_span!("case", name);
        span.with_subscriber(|(id, dispatch)| {
            if let Some(span) = dispatch
                .downcast_ref::<Registry>()
                .and_then(|registry| registry.span(id))
            {
                span.extensions_mut().insert(self.clone());
            }
        });
        span
    }

    pub fn lines(&self) -> String {
        self.0
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub struct LogCapture;
impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for LogCapture {
    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let Some(scope) = ctx.event_scope(event) else {
            return;
        };
        for span in scope {
            if let Some(buffer) = span.extensions().get::<CaseLogs>() {
                let mut line =
                    format!("{} {}", event.metadata().level(), event.metadata().target());
                event.record(
                    &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                        line.push_str(&format!(" {}={value:?}", field.name()))
                    },
                );
                let mut lines = buffer.0.lock().unwrap();
                if lines.len() == 200 {
                    lines.pop_front();
                }
                lines.push_back(line);
                break;
            }
        }
    }
}
