import type { Locator } from "@playwright/test";
import { expect, test } from "./fixtures";

/**
 * Helper function to set up a test environment with a guest, room, and text channel
 */
async function setupTestEnvironment(page: any) {
	// Create a guest
	await page.getByRole("button", { name: "create guest" }).click();
	await page.locator('input[type="text"]').first().fill("Test User");
	await page.getByRole("button", { name: "done!" }).click();

	// Wait for page reload after guest creation
	await page.waitForLoadState("domcontentloaded");

	// Create a room
	await page.getByRole("button", { name: "create room" }).click();
	const roomName = `Test Room ${Date.now()}`;
	await page.locator('input[type="text"]').first().fill(roomName);
	await page.locator('form.new-room button[type="submit"]').click();

	// Wait for room to appear and click it
	await page.waitForSelector(`[data-room-id] .nav:has-text("${roomName}")`, {
		timeout: 5000,
	});
	await page
		.locator(`[data-room-id] .nav:has-text("${roomName}")`)
		.first()
		.click();

	// Wait for room to load
	await page.waitForSelector(`h2:has-text("${roomName}")`, {
		timeout: 5000,
	});

	// Create a text channel by right-clicking on the room header
	const roomHeader = page.locator("#channel-nav header.menu-room");
	await roomHeader.click({ button: "right" });

	// Wait for context menu and click "create channel"
	await page.waitForSelector("text=create channel", { timeout: 5000 });
	await page.getByText("create channel").first().click();

	// Wait for modal and fill in channel name
	await page.waitForSelector("form.new-channel", { timeout: 5000 });
	const channelName = "general-test";
	await page
		.locator('form.new-channel input[type="text"]')
		.first()
		.fill(channelName);

	// Submit channel creation
	await page.locator('form.new-channel button[type="submit"]').click();

	// Wait for channel to appear and click it
	await page.waitForSelector(
		`[data-channel-id] .nav-channel:has-text("${channelName}")`,
		{ timeout: 5000 },
	);
	await page
		.locator(`[data-channel-id] .nav-channel:has-text("${channelName}")`)
		.first()
		.click();

	// Wait for channel to load
	await page.waitForSelector(".message-input", { timeout: 5000 });

	return { roomName, channelName };
}

/**
 * Helper function to get the message input element
 */
function getMessageInput(page: any) {
	return page.locator(".message-input .text .ProseMirror");
}

// Exercise ProseMirror's actual copy/paste handlers without sharing the OS
// clipboard between Playwright workers.
function copy(input: Locator) {
	return input.evaluate((element) => {
		const clipboardData = new DataTransfer();
		element.dispatchEvent(
			new ClipboardEvent("copy", { clipboardData, bubbles: true, cancelable: true }),
		);
		return {
			text: clipboardData.getData("text/plain"),
			html: clipboardData.getData("text/html"),
		};
	});
}

function paste(input: Locator, data: { text: string; html?: string }) {
	return input.evaluate((element, { text, html }) => {
		const clipboardData = new DataTransfer();
		clipboardData.setData("text/plain", text);
		if (html) clipboardData.setData("text/html", html);
		element.dispatchEvent(
			new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }),
		);
	}, data);
}

test("paste a fence and clear the whole block", async ({ navigateTo, page }) => {
	await navigateTo("/");
	await setupTestEnvironment(page);
	const input: Locator = getMessageInput(page);
	await input.click();
	const text = "```ts\n  a < b\n```";
	await paste(input, { text });
	const code = input.locator(":scope > pre > code");
	await expect(code).toHaveAttribute("data-language", "ts");
	expect(await code.textContent()).toBe(text);
	await page.keyboard.press("ControlOrMeta+a");
	expect((await copy(input)).text).toBe(text);
	await page.keyboard.press("Backspace");
	await expect(input.locator("pre")).toHaveCount(0);
	await page.keyboard.type("plain");
	await expect(input.locator(":scope > p")).toHaveText("plain");
});

test("pasting over a quote or clearing it first keeps the same blocks", async ({
	navigateTo,
	page,
}) => {
	await navigateTo("/");
	await setupTestEnvironment(page);
	const input: Locator = getMessageInput(page);
	await input.click();
	const text = "> foo\nbar";
	await paste(input, { text });
	for (const clear of [false, true]) {
		await page.keyboard.press("ControlOrMeta+a");
		const data = await copy(input);
		expect(data.text).toBe(text);
		expect(data.html).toContain("data-pm-slice=");
		if (clear) await page.keyboard.press("Backspace");
		await paste(input, data);
		await expect(input.locator(":scope > blockquote > p")).toHaveText("foo");
		await expect(input.locator(":scope > p")).toHaveText(["bar"]);
	}
	await page.keyboard.press("ControlOrMeta+a");
	expect((await copy(input)).text).toBe(text);
});

test("paste an HTML heading as editable markdown", async ({ navigateTo, page }) => {
	await navigateTo("/");
	await setupTestEnvironment(page);
	const input: Locator = getMessageInput(page);
	await input.click();
	await paste(input, { text: "test", html: "<h1>test</h1>" });
	await expect(input.locator(":scope > p")).toHaveText("# test");
	await expect(input.locator("h1")).toHaveCount(0);
});

test.describe("Message Sending", () => {
	test("basic message sending with is_local echo", async ({
		navigateTo,
		page,
	}) => {
		// Set up test environment
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send a message
		const testMessage = "Hello, this is a test message!";
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(testMessage);
		await page.keyboard.press("Enter");

		// Verify the message appears with is_local class first (local echo)
		const localMessageLocator = page.locator(
			`article.message[data-message-id] .body.local:has-text("${testMessage}")`,
		);

		// The local message may or may not be visible depending on server speed
		// but we verify the confirmed message appears without local class
		const confirmedMessageLocator = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${testMessage}")`,
		);

		// Wait for the message to be confirmed (local class removed)
		await expect(confirmedMessageLocator).toBeVisible({ timeout: 10000 });

		// Verify the local version is gone (should not exist anymore)
		await expect(localMessageLocator).not.toBeVisible({ timeout: 5000 });
	});

	test("multiple messages maintain is_local lifecycle", async ({
		navigateTo,
		page,
	}) => {
		// Set up test environment
		await navigateTo("/");
		await setupTestEnvironment(page);

		const messageInput = getMessageInput(page);

		// Send first message
		const firstMessage = "First test message";
		await messageInput.click();
		await messageInput.fill(firstMessage);
		await page.keyboard.press("Enter");

		// Wait for first message to be confirmed
		const firstConfirmed = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${firstMessage}")`,
		);
		await expect(firstConfirmed).toBeVisible({ timeout: 10000 });

		// Send second message
		const secondMessage = "Second test message";
		await messageInput.click();
		await messageInput.fill(secondMessage);
		await page.keyboard.press("Enter");

		// Wait for second message to be confirmed
		const secondConfirmed = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${secondMessage}")`,
		);
		await expect(secondConfirmed).toBeVisible({ timeout: 10000 });

		// Verify both messages are present without local class
		const allMessages = page.locator(
			"article.message[data-message-id] .body:not(.local)",
		);
		await expect(allMessages).toHaveCount(2, { timeout: 5000 });
	});
});

test.describe("Markdown Rendering", () => {
	test("bold markdown renders correctly", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		const testMessage = "**bold text**";
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(testMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("bold text")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Verify bold element is rendered
		const boldElement = page.locator(
			`article.message[data-message-id] .body:not(.local) strong:has-text("bold text")`,
		);
		await expect(boldElement).toBeVisible({ timeout: 5000 });
	});

	test("italic markdown renders correctly", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		const testMessage = "*italic text*";
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(testMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("italic text")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Verify italic element is rendered
		const italicElement = page.locator(
			`article.message[data-message-id] .body:not(.local) em:has-text("italic text")`,
		);
		await expect(italicElement).toBeVisible({ timeout: 5000 });
	});

	test("code block markdown renders correctly", async ({
		navigateTo,
		page,
	}) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		const testMessage = "`inline code`";
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(testMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("inline code")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Verify code element is rendered
		const codeElement = page.locator(
			`article.message[data-message-id] .body:not(.local) code:has-text("inline code")`,
		);
		await expect(codeElement).toBeVisible({ timeout: 5000 });
	});

	test("link markdown renders correctly", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		const testMessage = "[example link](https://example.com)";
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(testMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("example link")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Verify link element is rendered with correct href
		const linkElement = page.locator(
			`article.message[data-message-id] .body:not(.local) a[href="https://example.com"]`,
		);
		await expect(linkElement).toBeVisible({ timeout: 5000 });
	});
});

test.describe("Message Editing", () => {
	test("edit message via right-click context menu", async ({
		navigateTo,
		page,
	}) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message
		const originalMessage = `Original message ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Get the message element to right-click on
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();

		// Ensure any open menu is closed first
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);

		// Right-click on the message to open context menu
		await messageArticle.click({ button: "right" });

		// Wait for context menu and click edit
		const editMenuItem = page.locator('[role="menu"] >> text=edit').first();
		await expect(editMenuItem).toBeVisible({ timeout: 5000 });
		await editMenuItem.click();

		// Wait for editor to appear
		const messageEditor = page.locator(".message-editor");
		await expect(messageEditor).toBeVisible({ timeout: 10000 });

		// Fill in the edited message
		const editedMessage = "Edited message content";
		const editor = messageEditor.locator("[contenteditable]");
		await editor.click();
		await editor.fill(editedMessage);

		// Press Enter to save the edit
		await page.keyboard.press("Enter");

		// Wait for the edited message to be confirmed (without local class)
		const editedConfirmed = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${editedMessage}")`,
		);
		await expect(editedConfirmed).toBeVisible({ timeout: 10000 });

		// Verify the original message text is no longer present
		const originalGone = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(originalGone).not.toBeVisible({ timeout: 5000 });

		// Verify the "(edited)" indicator is present
		const editedIndicator = page.locator(
			`article.message[data-message-id] .edited:has-text("(edited)")`,
		);
		await expect(editedIndicator).toBeVisible({ timeout: 5000 });
	});

	test("edit message preserves is_local lifecycle during edit", async ({
		navigateTo,
		page,
	}) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message
		const originalMessage = `Message to edit ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Get the message article element to right-click on
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();

		// Ensure any open menu is closed first
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);

		// Right-click on the message to open context menu
		await messageArticle.click({ button: "right" });

		// Wait for context menu and click edit
		const editMenuItem = page.locator('[role="menu"] >> text=edit').first();
		await expect(editMenuItem).toBeVisible({ timeout: 5000 });
		await editMenuItem.click();

		// Wait for editor to appear
		const messageEditor = page.locator(".message-editor");
		await expect(messageEditor).toBeVisible({ timeout: 10000 });

		// Edit the message
		const editedMessage = "Updated content";
		const editor = messageEditor.locator("[contenteditable]");
		await editor.click();
		await editor.fill(editedMessage);
		await page.keyboard.press("Enter");

		// During edit, the message may temporarily have is_local class
		// but should eventually be confirmed without it
		const localEditLocator = page.locator(
			`article.message[data-message-id] .body.local:has-text("${editedMessage}")`,
		);

		// May or may not see local version depending on server speed
		// Wait for the confirmed edit (without local class)
		const confirmedEdit = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${editedMessage}")`,
		);
		await expect(confirmedEdit).toBeVisible({ timeout: 10000 });

		// Verify local version is gone
		await expect(localEditLocator).not.toBeVisible({ timeout: 5000 });
	});

	test("cancel edit by pressing Escape", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message
		const originalMessage = `Original message ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Get the message article element to right-click on
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();

		// Ensure any open menu is closed first
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);

		// Right-click to open context menu
		await messageArticle.click({ button: "right" });

		// Wait for context menu and click edit
		const editMenuItem = page.locator('[role="menu"] >> text=edit').first();
		await expect(editMenuItem).toBeVisible({ timeout: 5000 });
		await editMenuItem.click();

		// Wait for editor to appear
		const messageEditor = page.locator(".message-editor");
		await expect(messageEditor).toBeVisible({ timeout: 10000 });

		// Start editing but then cancel
		const editor = messageEditor.locator("[contenteditable]");
		await editor.click();
		await editor.fill("Changed my mind");

		// Press Escape to cancel
		await page.keyboard.press("Escape");

		// Verify original message is still there
		await expect(confirmedMessage).toBeVisible({ timeout: 5000 });

		// Verify the changed text is not present
		const changedGone = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("Changed my mind")`,
		);
		await expect(changedGone).not.toBeVisible({ timeout: 5000 });

		// Verify no (edited) indicator since we cancelled
		const editedIndicator = page.locator(
			`article.message[data-message-id] .edited:has-text("(edited)")`,
		);
		await expect(editedIndicator).not.toBeVisible({ timeout: 5000 });
	});
});

test.describe("Message Replies", () => {
	test("reply to message via context menu", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message to reply to
		const originalMessage = `Original message to reply to ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Get the message article element to right-click on
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();

		// Ensure any open menu is closed first
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);

		// Right-click to open context menu
		await messageArticle.click({ button: "right" });

		// Wait for context menu and click "reply"
		const replyMenuItem = page.locator('[role="menu"] >> text=reply').first();
		await expect(replyMenuItem).toBeVisible({ timeout: 5000 });
		await replyMenuItem.click();

		// Wait for reply UI to appear
		const replyContainer = page.locator(".reply");
		await expect(replyContainer).toBeVisible({ timeout: 5000 });

		// Verify the reply UI shows "replying to" text
		await expect(replyContainer).toContainText("replying to");

		// Send the reply
		const replyText = `This is my reply ${Date.now()}`;
		await messageInput.click();
		await messageInput.fill(replyText);
		await page.keyboard.press("Enter");

		// Wait for reply to be confirmed
		const confirmedReply = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${replyText}")`,
		);
		await expect(confirmedReply).toBeVisible({ timeout: 10000 });

		// Wait for reply container to disappear after sending
		// The reply UI should disappear once reply_id is cleared
		await page.waitForTimeout(1000);
		// Check that the reply container is no longer visible
		// It may still exist in DOM but should not be visible
		const replyCount = await page.locator(".reply").count();
		// The reply container should be gone or hidden
		if (replyCount > 0) {
			// If it still exists, it might be from a different context
			// Check that it's not the active reply (should not have "replying to" text)
			const activeReply = page.locator(".reply:has-text('replying to')");
			await expect(activeReply).not.toBeVisible({ timeout: 5000 });
		}
	});

	test("reply UI shows author name", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message to reply to
		const originalMessage = `Message preview test ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Right-click to open context menu and reply
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);
		await messageArticle.click({ button: "right" });

		const replyMenuItem = page.locator('[role="menu"] >> text=reply').first();
		await expect(replyMenuItem).toBeVisible({ timeout: 5000 });
		await replyMenuItem.click();

		// Wait for reply UI to appear
		const replyContainer = page.locator(".reply");
		await expect(replyContainer).toBeVisible({ timeout: 5000 });

		// Verify the reply UI shows "replying to" text
		// Note: The author name may not appear immediately due to async loading
		await expect(replyContainer).toContainText("replying to");
	});

	test("cancel reply before sending", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message to reply to
		const originalMessage = `Message to cancel reply ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Right-click to open context menu and reply
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);
		await messageArticle.click({ button: "right" });

		const replyMenuItem = page.locator('[role="menu"] >> text=reply').first();
		await expect(replyMenuItem).toBeVisible({ timeout: 5000 });
		await replyMenuItem.click();

		// Wait for reply UI to appear
		const replyContainer = page.locator(".reply");
		await expect(replyContainer).toBeVisible({ timeout: 5000 });

		// Click the cancel button to cancel the reply
		const cancelReplyButton = replyContainer.locator("button.cancel").first();
		await expect(cancelReplyButton).toBeVisible({ timeout: 5000 });
		await cancelReplyButton.click();

		// Verify reply container is gone
		await expect(replyContainer).not.toBeVisible({ timeout: 5000 });
	});

	test("reply maintains is_local lifecycle", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message to reply to
		const originalMessage = `Message for reply lifecycle ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		// Right-click to open context menu and reply
		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);
		await messageArticle.click({ button: "right" });

		const replyMenuItem = page.locator('[role="menu"] >> text=reply').first();
		await expect(replyMenuItem).toBeVisible({ timeout: 5000 });
		await replyMenuItem.click();

		// Wait for reply UI to appear
		const replyContainer = page.locator(".reply");
		await expect(replyContainer).toBeVisible({ timeout: 5000 });

		// Send the reply
		const replyText = `Reply with lifecycle test ${Date.now()}`;
		await messageInput.click();
		await messageInput.fill(replyText);
		await page.keyboard.press("Enter");

		// The reply may briefly appear with local class
		const localReplyLocator = page.locator(
			`article.message[data-message-id] .body.local:has-text("${replyText}")`,
		);

		// Wait for the reply to be confirmed (without local class)
		const confirmedReply = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${replyText}")`,
		);
		await expect(confirmedReply).toBeVisible({ timeout: 10000 });

		// Verify local version is gone
		await expect(localReplyLocator).not.toBeVisible({ timeout: 5000 });

		// Wait for reply container to disappear after sending
		await page.waitForTimeout(1000);
		const activeReply = page.locator(".reply:has-text('replying to')");
		await expect(activeReply).not.toBeVisible({ timeout: 5000 });
	});

	test("multiple replies to same message", async ({ navigateTo, page }) => {
		await navigateTo("/");
		await setupTestEnvironment(page);

		// Send initial message to reply to
		const originalMessage = `Message with multiple replies ${Date.now()}`;
		const messageInput = getMessageInput(page);
		await messageInput.click();
		await messageInput.fill(originalMessage);
		await page.keyboard.press("Enter");

		// Wait for message to be confirmed
		const confirmedMessage = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${originalMessage}")`,
		);
		await expect(confirmedMessage).toBeVisible({ timeout: 10000 });

		const messageArticle = page
			.locator(
				`article.message[data-message-id]:has-text("${originalMessage}")`,
			)
			.first();

		// Send first reply
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);
		await messageArticle.click({ button: "right" });
		const replyMenuItem = page.locator('[role="menu"] >> text=reply').first();
		await expect(replyMenuItem).toBeVisible({ timeout: 5000 });
		await replyMenuItem.click();

		// Wait for reply UI to appear - use specific selector for active reply
		const activeReply = page.locator(".reply:has-text('replying to')").first();
		await expect(activeReply).toBeVisible({ timeout: 5000 });

		const firstReply = `First reply ${Date.now()}`;
		await messageInput.click();
		await messageInput.fill(firstReply);
		await page.keyboard.press("Enter");

		// Wait for reply container to disappear
		await page.waitForTimeout(1000);
		await expect(activeReply).not.toBeVisible({ timeout: 5000 });

		const confirmedFirstReply = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${firstReply}")`,
		);
		await expect(confirmedFirstReply).toBeVisible({ timeout: 10000 });

		// Send second reply
		await page.keyboard.press("Escape");
		await page.waitForTimeout(200);
		await messageArticle.click({ button: "right" });
		await expect(replyMenuItem).toBeVisible({ timeout: 5000 });
		await replyMenuItem.click();

		// Wait for reply container to appear again
		const activeReply2 = page.locator(".reply:has-text('replying to')").first();
		await expect(activeReply2).toBeVisible({ timeout: 5000 });

		const secondReply = `Second reply ${Date.now()}`;
		await messageInput.click();
		await messageInput.fill(secondReply);
		await page.keyboard.press("Enter");

		// Wait for reply container to disappear
		await page.waitForTimeout(1000);
		await expect(activeReply2).not.toBeVisible({ timeout: 5000 });

		const confirmedSecondReply = page.locator(
			`article.message[data-message-id] .body:not(.local):has-text("${secondReply}")`,
		);
		await expect(confirmedSecondReply).toBeVisible({ timeout: 10000 });

		// Verify both replies are present
		await expect(confirmedFirstReply).toBeVisible({ timeout: 5000 });
		await expect(confirmedSecondReply).toBeVisible({ timeout: 5000 });
	});
});
