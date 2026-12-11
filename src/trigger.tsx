import React from "react";
import ReactDOM from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import "./index.css";

function TriggerBadge() {
  const handleClick = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    void invoke("trigger_selection_from_badge").catch(() => {});
  };

  return (
    <div
      onMouseEnter={() => {
        void invoke("set_trigger_hover_paused", { paused: true }).catch(() => {});
      }}
      onMouseLeave={() => {
        void invoke("set_trigger_hover_paused", { paused: false }).catch(() => {});
      }}
      className="flex h-screen w-screen items-center justify-center bg-transparent select-none"
    >
      <button
        type="button"
        onMouseDown={(e) => {
          e.preventDefault();
          e.stopPropagation();
        }}
        onClick={handleClick}
        title="点击秒译选中文本"
        className="group flex h-8 w-8 items-center justify-center rounded-xl border border-white/60 bg-white/95 p-1 shadow-lg ring-1 ring-slate-900/10 transition hover:scale-110 active:scale-95 dark:border-slate-700/80 dark:bg-slate-800/95 dark:ring-white/10"
      >
        <img
          src="/icon.png"
          alt="秒译"
          draggable={false}
          className="h-6 w-6 rounded-lg"
        />
      </button>
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("trigger-root")!).render(
  <React.StrictMode>
    <TriggerBadge />
  </React.StrictMode>
);
