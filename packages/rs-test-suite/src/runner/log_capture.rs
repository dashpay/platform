use std::{
    collections::VecDeque,
    fmt::{self, Write},
    sync::{Arc, LazyLock, Mutex},
};
use tracing::{Event, Level, Metadata, Span, Subscriber};
use tracing_subscriber::{filter::Targets, layer::Context, registry::LookupSpan, Layer, Registry};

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

// Stop formatting large SDK responses as soon as the line is full.
#[derive(Default)]
struct LogLine(String);

impl Write for LogLine {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let remaining = 2048 - self.0.len();
        let end = text.floor_char_boundary(remaining);
        self.0.push_str(&text[..end]);
        if end < text.len() {
            return Err(fmt::Error);
        }
        Ok(())
    }
}

pub struct LogCapture;

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for LogCapture {
    fn enabled(&self, meta: &Metadata<'_>, _: Context<'_, S>) -> bool {
        static LEVELS: LazyLock<Targets> = LazyLock::new(|| {
            Targets::new()
                .with_target("platform_test_suite", Level::TRACE)
                .with_target("dash_sdk", Level::DEBUG)
                .with_target("rs_dapi_client", Level::DEBUG)
                .with_default(Level::WARN)
        });
        LEVELS.would_enable(meta.target(), meta.level())
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let Some(scope) = ctx.event_scope(event) else {
            return;
        };
        for span in scope {
            if let Some(buffer) = span.extensions().get::<CaseLogs>() {
                let mut line = LogLine::default();
                let mut result = write!(
                    line,
                    "{} {}",
                    event.metadata().level(),
                    event.metadata().target()
                );
                event.record(
                    &mut |field: &tracing::field::Field, value: &dyn fmt::Debug| {
                        if result.is_ok() {
                            result = write!(line, " {}={value:?}", field.name());
                        }
                    },
                );
                let mut lines = buffer.0.lock().unwrap();
                if lines.len() == 200 {
                    lines.pop_front();
                }
                lines.push_back(line.0.replace(['\r', '\n'], " "));
                break;
            }
        }
    }
}
