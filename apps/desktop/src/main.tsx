import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { hydrateCachedTheme } from "./lib/themes";
import "./styles/tokens.css";

hydrateCachedTheme();

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
