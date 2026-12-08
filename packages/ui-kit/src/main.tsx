import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { applyShellPrefs, loadShellPrefs } from "./prefs";
import "./index.css";

// 首帧前应用主题/密度，避免闪白
applyShellPrefs(loadShellPrefs());

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);