import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { initializePlanner } from "../../../sdk/planner/index";
import "./i18n";
import { ThemeProvider } from "./theme/ThemeProvider";
import "./styles.css";

const root = createRoot(document.getElementById("root")!);
void initializePlanner().then(() => root.render(
  <StrictMode>
    <ThemeProvider><App /></ThemeProvider>
  </StrictMode>,
)).catch((error: unknown) => {
  root.render(<p role="alert">Could not load the Markdown reader. {String(error)}</p>);
});
