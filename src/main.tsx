import React from "react";
import ReactDOM from "react-dom/client";
import "@primer/primitives/dist/css/functional/themes/light.css";
import "@primer/primitives/dist/css/functional/themes/dark.css";
import "@primer/primitives/dist/css/functional/themes/dark-dimmed.css";
import "@primer/primitives/dist/css/primitives.css";
import "./styles.css";
import { applyTheme, type ThemeChoice } from "./lib/theme";
import App from "./App";

// Apply the saved theme before first paint to avoid a light flash in dark mode.
applyTheme((localStorage.getItem("wte.theme") as ThemeChoice) || "system");

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
