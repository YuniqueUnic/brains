import { randomUUID } from "node:crypto";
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
  it("follows the original note's history and undoes both the inline rename and its backlink", async ({ actor, page }) => {
    const directory = `rename-${randomUUID()}`;
    const source = `${directory}/before.md`;
    const target = `${directory}/after.md`;
    const referrer = `${directory}/index.md`;
    const api = CallBrainsApi.using(Instance.baseUrl, Instance.token);
    actor.whoCan(api);
    await page.addInitScript(() => localStorage.setItem("brains-lang", "en"));
    await actor.attemptsTo(
      SeedNoteViaApi(source, "# First edition\nAn older paragraph."),
      AnotherClientRewrites(source, "# Reader\n## Reader\n## Reader-1\n## API  Guide\n"),
      SeedNoteViaApi(referrer, "[Guide](before.md#reader)"),
      SignIn(), OpenNote(source),
    );
    await renameInline(page, source, source.replace("before.md", "Before.md"));
    const error = page.getByTestId("banner");
    await expect(error).toContainText("old path keeps its history");
    await error.getByRole("button", { name: "Close" }).click();
    await renameInline(page, source, target);
    const notice = page.locator("[data-sonner-toast]").filter({ hasText: "Updated 1 link in 1 note" });
    await expect(notice).toBeVisible();
    await notice.hover();
    await expect(page.getByTestId("editor-path")).toHaveText(target);
    expect((await api.getText(`file?path=${encodeURIComponent(referrer)}`)).body).toBe("[Guide](after.md#reader)");
    await page.getByRole("button", { name: "Preview", exact: true }).click();
    await expect(page.getByTestId("markdown-preview").locator("h2").last()).toHaveAttribute("id", "api--guide");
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
    expect((await api.getText(`file?path=${encodeURIComponent(referrer)}`)).body).toBe("[Guide](before.md#reader)");
    const history = await api.get(`revisions?path=${encodeURIComponent(target)}`);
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
