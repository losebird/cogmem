import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "./api";

/** 视觉 OCR 异步任务的逐页进度（驱动导入行的进度文案）。 */
export interface IngestProgress {
  filename: string;
  done: number;
  total: number;
}

const POLL_MS = 800;

/**
 * 视觉 OCR 异步任务跟踪（2026-12-11 异步任务模型）。
 *
 * `POST /v1/ingest/document` 现可能返回两种回执：
 * - 同步报告（md/图片/docling 文本路径）——立即出结果，无 task_id；
 * - 202 任务回执（薄文本层 PDF 的视觉 OCR）——含 `task_id`，逐页 VLM 转录在
 *   后台跑，需轮询 `GET /v1/ingest/tasks/{id}` 取进度/结果。
 *
 * 本 hook 封装「回执识别 → 轮询 → 进度态 → 终态回调」，并在组件卸载时自动
 * 停轮询（避免对已卸载组件 setState）。`track` 返回是否接管了异步任务：
 * true = 调用方应保持 busy 态直到 onDone/onFail 回调；false = 同步回执，
 * 调用方按原路径直接处理。
 */
export function useIngestTask() {
  const [progress, setProgress] = useState<IngestProgress | null>(null);
  const timer = useRef<number | null>(null);

  const clear = useCallback(() => {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  }, []);

  // 卸载清理：停轮询，杜绝卸载后 setState 泄漏
  useEffect(() => clear, [clear]);

  const track = useCallback(
    (
      receipt: any,
      filename: string,
      cb: { onDone: (result: any) => void; onFail: (error: string) => void },
    ): boolean => {
      const taskId = receipt?.task_id;
      if (!taskId) return false; // 同步回执——调用方原路径处理
      setProgress({ filename, done: 0, total: receipt.pages_total ?? 0 });
      const tick = async () => {
        try {
          const t = await api.get(`/v1/ingest/tasks/${encodeURIComponent(taskId)}`);
          if (t?.status === "transcribing") {
            setProgress({ filename, done: t.pages_done ?? 0, total: t.pages_total ?? 0 });
            timer.current = window.setTimeout(tick, POLL_MS);
          } else if (t?.status === "done") {
            setProgress(null);
            cb.onDone(t.result ?? {});
          } else {
            setProgress(null);
            cb.onFail(String(t?.error ?? "ingest task failed"));
          }
        } catch (e: any) {
          setProgress(null);
          cb.onFail(String(e?.message ?? e));
        }
      };
      timer.current = window.setTimeout(tick, POLL_MS);
      return true;
    },
    [],
  );

  return { progress, track };
}