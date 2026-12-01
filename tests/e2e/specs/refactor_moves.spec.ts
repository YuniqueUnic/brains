import { randomUUID } from "node:crypto";
import { readFile } from "node:fs/promises";
import { headingIds, initializePlanner } from "../../../sdk/planner/index";
import { API_VERSION, API_VERSION_HEADER } from "../../../sdk/typescript/api-version";
import { expect, type Page } from "@playwright/test";
import { describe, it } from "@serenity-js/playwright-test";
import { CallBrainsApi } from "../screenplay/abilities/CallBrainsApi";
import { SignIn } from "../screenplay/tasks/Authoring";
import { AnotherClientRewrites, OpenNote, SeedNoteViaApi } from "../screenplay/tasks/Navigation";
import { Instance } from "../screenplay/support/Instance";

async function renameInline(page: Page, source: string, target: string) {
  const tree = page.getByTestId("file-list");
  await tree.getByText(source, { exact: true }).click({ button: "right" });
  await page.getByTestId("menu-rename").click();
  const input = tree.getByRole("textbox", { name: "Rename" });
  await input.fill(target);
  await input.press("Enter");
}

describe("refactor-safe moves", () => {
  it("follows history and undoes a case-only inline rename with its backlink", async ({ actor, page }) => {
    const directory = `rename-${randomUUID()}`;
    const source = `${directory}/before.md`;
    const target = `${directory}/Before.md`;
    const referrer = `${directory}/index.md`;
    const api = CallBrainsApi.using(Instance.baseUrl, Instance.token);
    actor.whoCan(api);
    const requests: { path: string; date?: string }[] = [];
    page.on("request", request => {
      const path = new URL(request.url()).pathname;
      if (path.startsWith("/api/")) requests.push({ path, date: request.headers()[API_VERSION_HEADER.toLowerCase()] });
    });
    await page.addInitScript(() => localStorage.setItem("brains-lang", "en"));
    const markdown = [
      "# Reader", "[Jump to section](#foo-bar)", "## Reader\n## Reader-1\n## API  Guide\n## <em>Markup</em> $x^2$",
      ...Array.from({ length: 45 }, (_, i) => "Guide paragraph " + (i + 1) + "."),
      "Foo\nbar\n===",
    ].join("\n\n");
    await initializePlanner(await readFile(new URL("../../../sdk/planner/generated/planner_bg.wasm", import.meta.url)));
    await actor.attemptsTo(
      SeedNoteViaApi(source, "# First edition\nAn older paragraph."),
      AnotherClientRewrites(source, markdown),
      SeedNoteViaApi(referrer, "[Guide](before.md#foo-bar)"),
      SignIn(), OpenNote(source),
    );
    await renameInline(page, source, target);
    const notice = page.locator("[data-sonner-toast]").filter({ hasText: "Updated 1 link in 1 note" });
    await expect(notice).toBeVisible();
    await notice.hover();
    await expect(page.getByTestId("editor-path")).toHaveText(target);
    expect((await api.getText(`file?path=${encodeURIComponent(referrer)}`)).body).toBe("[Guide](Before.md#foo-bar)");
    await page.getByRole("button", { name: "Preview", exact: true }).click();
    const reader = page.getByTestId("markdown-preview");
    expect(await reader.locator("h1,h2").evaluateAll(headings => headings.map(h => h.id))).toEqual(headingIds(markdown));
    await expect(reader.locator("h2[id='markup-x2'] em")).toHaveText("Markup");
    const section = reader.locator("h1[id='foo-bar']");
    await expect(section).not.toBeInViewport();
    await reader.getByRole("link", { name: "Jump to section" }).click();
    await expect(section).toBeInViewport();
    await page.getByRole("button", { name: "Properties", exact: true }).click();
    await page.getByTestId("history-toggle").click();
    const old = page.getByTestId("history-list").locator(`[data-revision-path="${source}"]`).filter({ hasText: "gen 1" });
    await old.getByRole("button", { name: "View", exact: true }).click();
    const preview = page.getByTestId("revision-view-dialog");
    await expect(preview).toContainText("An older paragraph.");
    await expect(preview.getByTestId("restore-from-view")).toHaveCount(0);
    await preview.getByRole("button", { name: "Close", exact: true }).click();
    await notice.getByRole("button", { name: "Undo" }).click();
    await expect(page.getByTestId("editor-path")).toHaveText(source);
    await expect(page.locator("[data-sonner-toast]").filter({ hasText: "Move undone." })).toBeVisible();
    expect((await api.getText(`file?path=${encodeURIComponent(referrer)}`)).body).toBe("[Guide](before.md#foo-bar)");
    const history = await api.get(`revisions?path=${encodeURIComponent(target)}`);
    expect(requests.map(request => request.path)).toEqual(expect.arrayContaining([
      "/api/v1/session", "/api/v1/file", "/api/v1/revision",
    ]));
    expect([...new Set(requests.map(request => request.date))]).toEqual([API_VERSION]);
    expect((await history.json()).items.map((r: { action: string }) => r.action)).toEqual(["trash", "copy"]);
  });

  it("moves a whole folder and refuses to undo over an independently edited referrer", async ({ actor, page }) => {
    const folder = `folder-${randomUUID()}`;
    const destination = `archive-${randomUUID()}`;
    const index = `${folder}-index.md`;
    const api = CallBrainsApi.using(Instance.baseUrl, Instance.token);
    actor.whoCan(api);
    await page.addInitScript(() => localStorage.setItem("brains-lang", "en"));
    await actor.attemptsTo(
      SeedNoteViaApi(`${folder}/a.md`, "[B](b.md#b)"),
      SeedNoteViaApi(`${folder}/b.md`, "# B"),
      SeedNoteViaApi(index, `[A](${folder}/a.md)`),
      SignIn(),
    );
    await page.getByTestId("file-list").getByText(folder, { exact: true }).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Move to…" }).click();
    const input = page.getByTestId("move-destination");
    await input.fill(destination);
    await input.press("Enter");
    const notice = page.locator("[data-sonner-toast]").filter({ hasText: "Moved 2 files. Updated 1 link in 1 note." });
    await expect(notice).toBeVisible();
    expect((await api.getText(`file?path=${encodeURIComponent(index)}`)).body).toBe(`[A](${destination}/${folder}/a.md)`);
    await actor.attemptsTo(AnotherClientRewrites(index, "A collaborator's edit"));
    await notice.getByRole("button", { name: "Undo", exact: true }).click();
    await expect(page.locator("[data-sonner-toast]").filter({ hasText: "changed since the move" })).toBeVisible();
    expect((await api.getText(`file?path=${encodeURIComponent(index)}`)).body).toBe("A collaborator's edit");
    expect((await api.getText(`file?path=${destination}/${folder}/a.md`)).body).toBe("[B](b.md#b)");
    expect((await api.get(`file?path=${folder}/a.md`)).status).toBe(410);
  });
});
