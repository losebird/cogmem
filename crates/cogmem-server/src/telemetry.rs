//! OTel 追踪导出（issue #9，SPEC §4.2 可观测性）。
//!
//! 可选 cargo feature `otlp` + 环境变量 `COGMEM_OTLP_ENDPOINT` 双重开关：
//! 任一未满足时 [`init`] 返回 `None`，本模块其余入口为零成本 no-op，
//! 导出依赖不参与编译，默认构建二进制体积与依赖树不受影响（<50MB KPI 不破）。
//!
//! 导出走 OTLP HTTP protobuf（reqwest blocking，无 tonic/gRPC），
//! 批量异步导出，[`Telemetry::shutdown`] 在守护进程退出前强制 flush。

/// 守护进程启动时调用；未启用（feature 关或 endpoint 未设）返回 `None`。
pub fn init() -> Option<Telemetry> {
    #[cfg(feature = "otlp")]
    {
        let Ok(endpoint) = std::env::var("COGMEM_OTLP_ENDPOINT") else {
            return None;
        };
        // jsonschema（workspace 锁）经 reqwest 拉入 rustls-no-provider：
        // reqwest 构建任何 Client 前若无已安装的 crypto provider 会 panic，
        // 这里显式装上（aws-lc-rs 已在依赖图中编译，零新增体积）
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        // reqwest blocking 客户端不能在 tokio 运行时线程内构建（会 panic），
        // 挪到全新 OS 线程构建后取回
        let exporter = match std::thread::spawn({
            let endpoint = endpoint.clone();
            move || {
                use opentelemetry_otlp::WithExportConfig as _;
                opentelemetry_otlp::SpanExporter::builder()
                    .with_http()
                    .with_endpoint(&endpoint)
                    .build()
            }
        })
        .join()
        {
            Ok(Ok(e)) => e,
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "otlp exporter build failed; tracing stays no-op");
                return None;
            }
            Err(_) => {
                tracing::warn!("otlp exporter build thread panicked; tracing stays no-op");
                return None;
            }
        };
        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_resource(
                opentelemetry_sdk::Resource::builder()
                    .with_service_name("cogmem")
                    .build(),
            )
            .build();
        opentelemetry::global::set_tracer_provider(provider.clone());
        tracing::info!(%endpoint, "otlp trace export enabled");
        Some(Telemetry { provider })
    }
    #[cfg(not(feature = "otlp"))]
    {
        None
    }
}

/// init 的返回句柄：持有 provider 以便退出前 flush。
pub struct Telemetry {
    #[cfg(feature = "otlp")]
    provider: opentelemetry_sdk::trace::SdkTracerProvider,
}

impl Telemetry {
    /// 优雅退出：flush 批量导出队列并关闭导出器。
    pub fn shutdown(self) {
        #[cfg(feature = "otlp")]
        {
            let _ = self.provider.shutdown();
        }
    }
}

/// RAII span：drop 即结束并进入导出队列；未启用导出时为零尺寸 no-op。
pub struct Guard {
    #[cfg(feature = "otlp")]
    span: opentelemetry::global::BoxedSpan,
}

/// 开启一个 Server span（热路径：observe / search / precheck）。
pub fn start(name: &'static str) -> Guard {
    #[cfg(feature = "otlp")]
    {
        use opentelemetry::trace::Tracer as _;
        let tracer = opentelemetry::global::tracer("cogmem");
        Guard {
            span: tracer
                .span_builder(name)
                .with_kind(opentelemetry::trace::SpanKind::Server)
                .start(&tracer),
        }
    }
    #[cfg(not(feature = "otlp"))]
    {
        let _ = name;
        Guard {}
    }
}

impl Guard {
    /// 记录低敏属性（工作区/决策类型等；检索词与记忆内容一律不入 span）。
    /// 参数仅 otlp feature 下被消费——默认构建以 cfg_attr 抑制未用警告。
    #[cfg_attr(not(feature = "otlp"), allow(unused_variables))]
    pub fn attr(&mut self, key: &'static str, value: impl Into<String>) {
        #[cfg(feature = "otlp")]
        {
            use opentelemetry::trace::Span as _;
            self.span.set_attribute(opentelemetry::KeyValue::new(
                key,
                opentelemetry::Value::from(value.into()),
            ));
        }
    }

    /// 标记失败（HTTP 层错误），随 span 结束导出。
    #[cfg_attr(not(feature = "otlp"), allow(unused_variables))]
    pub fn error(&mut self, description: String) {
        #[cfg(feature = "otlp")]
        {
            use opentelemetry::trace::Span as _;
            self.span.set_status(opentelemetry::trace::Status::Error {
                description: description.into(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_is_inert_without_exporter() {
        // init 未调用（或 endpoint 未设）时全局 tracer 为 no-op：
        // start/attr/error 必须安全无副作用（feature 关闭时同样通过）。
        let mut g = start("test.inert");
        g.attr("workspace_id", "ws-1");
        g.error("boom".into());
    }
}