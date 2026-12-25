import assert from "node:assert/strict";
import { createServer } from "vite";
import { chromium } from "playwright-core";
import { fileURLToPath } from "node:url";
import test from "node:test";

const appDir = fileURLToPath(new URL("..", import.meta.url));
const chromePath = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

const harness = `
import React, { useState } from "react";
import { createRoot } from "react-dom/client";
import { Toast, ToastProvider } from "/src/components/shared/Toast.tsx";

function UpdateToastHarness() {
  const [status, setStatus] = useState("available");

  const toast = status === "available" ? (
    React.createElement(Toast, {
      tone: "success",
      message: "Tendi 0.2.2 is available.",
      action: { label: "Install", onClick: () => setStatus("installing") },
      onDismiss: () => setStatus("idle"),
    })
  ) : status === "installing" ? (
    React.createElement(Toast, {
      tone: "info",
      message: "Installing Tendi update…",
    })
  ) : status === "error" ? (
    React.createElement(Toast, {
      tone: "error",
      message: "Update failed: network error",
      onDismiss: () => setStatus("idle"),
    })
  ) : null;

  return React.createElement(
    ToastProvider,
    null,
    toast,
    React.createElement("button", { type: "button", onClick: () => setStatus("error") }, "Trigger error"),
  );
}

createRoot(document.getElementById("root")).render(React.createElement(UpdateToastHarness));
`;

test("clears omitted action and dismiss controls when a mounted Toast updates props", async () => {
  const server = await createServer({
    root: appDir,
    appType: "spa",
    logLevel: "silent",
    plugins: [{
      name: "toast-update-test-harness",
      resolveId(id) {
        return id === "/__toast-update-harness.tsx" ? "\0toast-update-harness" : null;
      },
      load(id) {
        return id === "\0toast-update-harness" ? harness : null;
      },
    }],
    server: { host: "127.0.0.1", port: 0 },
  });
  await server.listen();
  const port = server.httpServer.address().port;
  const browser = await chromium.launch({ headless: true, executablePath: chromePath });

  try {
    const page = await browser.newPage();
    await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: "domcontentloaded" });
    await page.evaluate(async () => {
      document.body.innerHTML = '<div id="root"></div>';
      await import("/__toast-update-harness.tsx");
    });

    const installButton = page.getByRole("button", { name: "Install" });
    const dismissButton = page.getByRole("button", { name: "Dismiss notification" });
    await installButton.waitFor();
    assert.equal(await dismissButton.count(), 1);

    await installButton.click();
    await page.getByText("Installing Tendi update…").waitFor();
    assert.equal(await installButton.count(), 0, "installing toast should not retain the Install button");
    assert.equal(await dismissButton.count(), 0, "installing toast should not retain the dismiss button");

    await page.getByRole("button", { name: "Trigger error" }).click();
    await page.getByText("Update failed: network error").waitFor();
    assert.equal(await installButton.count(), 0, "error toast should not retain the Install button");
    assert.equal(await dismissButton.count(), 1, "error toast should render its own dismiss button");
  } finally {
    await browser.close();
    await server.close();
  }
});
