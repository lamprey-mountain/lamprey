import { assertEquals } from "@std/assert";
import { BASE_URL, createTester } from "../common.ts";

Deno.test("Webhooks", async (t) => {
	const alice = await createTester("alice-wh");

	const room = await alice({
		url: "/room",
		method: "POST",
		body: { name: "Webhook Test Room", public: true },
		status: 201,
	});
	const channel = await alice({
		url: `/room/${room.id}/channel`,
		method: "POST",
		body: { name: "webhooks", type: "Text" },
		status: 201,
	});
	const channelId = channel.id;

	let webhookId: string;
	let webhookToken: string;

	await t.step("Alice creates a webhook", async () => {
		const webhook = await alice({
			url: `/channel/${channelId}/webhook`,
			method: "POST",
			body: { name: "Captain Hook" },
			status: 201,
		});
		assertEquals(webhook.name, "Captain Hook");
		webhookId = webhook.id;
		webhookToken = webhook.token;
	});

	let messageId: string;

	await t.step("Execute the webhook", async () => {
		const message = await alice({
			url: `/webhook/${webhookId}/${webhookToken}`,
			method: "POST",
			body: { content: "ahoy from webhook!" },
			status: 201,
		});
		assertEquals(message.latest_version.content, "ahoy from webhook!");
		messageId = message.id;
	});

	await t.step("Unknown webhook service is not treated as native", async () => {
		const response = await fetch(
			`${BASE_URL}/api/v1/webhook/${webhookId}/${webhookToken}/unknown`,
			{
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({ content: "must not post" }),
			},
		);
		assertEquals(response.status, 400);
		assertEquals((await response.json()).code, "InvalidWebhookService");
	});

	await t.step("Discord delivery uses the URL token, not a session", async () => {
		const url = `${BASE_URL}/api/v1/webhook/${webhookId}`;
		const post = (token: string, query = "") =>
			fetch(`${url}/${token}/discord${query}`, {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({
					content: "<@everyone>",
					embeds: [{ title: "CI", color: 255 }],
				}),
			});
		const denied = await post("wrong");
		await denied.text();
		assertEquals(denied.status, 404);
		const sent = await post(webhookToken);
		assertEquals(await sent.text(), "");
		assertEquals(sent.status, 204);
		const waited = await post(webhookToken, "?wait=true");
		const message = await waited.json();
		assertEquals(waited.status, 200);
		assertEquals(message.author_id, webhookId);
		assertEquals(message.channel_id, channelId);
		assertEquals(message.latest_version.embeds[0].title, "CI");
		assertEquals(message.latest_version.mentions, undefined);
	});

	await t.step("Get the webhook-sent message", async () => {
		const message = await alice({
			url: `/webhook/${webhookId}/${webhookToken}/message/${messageId}`,
			status: 200,
		});
		assertEquals(message.latest_version.content, "ahoy from webhook!");
	});

	await t.step("GitHub authenticates ignored events and posts issues", async () => {
		const url = `${BASE_URL}/api/v1/webhook/${webhookId}`;
		const post = (token: string, event: string, payload = {}) =>
			fetch(`${url}/${token}/github`, {
				method: "POST",
				headers: {
					"Content-Type": "application/json",
					"X-GitHub-Event": event,
				},
				body: JSON.stringify(payload),
			});
		const denied = await post("wrong", "ping");
		await denied.text();
		assertEquals(denied.status, 404);
		const ping = await post(webhookToken, "ping");
		assertEquals(await ping.text(), "");
		assertEquals(ping.status, 204);
		for (const headers of [
			new Headers({ "Content-Type": "application/json" }),
			new Headers({
				"Content-Type": "application/x-www-form-urlencoded",
				"X-GitHub-Event": "ping",
			}),
		]) {
			const response = await fetch(`${url}/${webhookToken}/github`, {
				method: "POST",
				headers,
				body: "{}",
			});
			assertEquals(response.status, 400);
			assertEquals((await response.json()).code, "InvalidData");
		}
		const invalid = await post(webhookToken, "push");
		await invalid.text();
		assertEquals(invalid.status, 400);
		const sent = await post(webhookToken, "issues", {
			action: "opened",
			repository: { full_name: "org/repo" },
			sender: { login: "bob" },
			issue: {
				number: 7,
				title: "Example",
				html_url: "https://github.com/org/repo/issues/7",
			},
		});
		const message = await sent.json();
		assertEquals(sent.status, 201);
		assertEquals(message.author_id, webhookId);
		assertEquals(message.channel_id, channelId);
		const embed = message.latest_version.embeds[0];
		assertEquals(embed.title, "[org/repo] Issue #7: Example");
		assertEquals(embed.author_name, "bob");
	});

	await t.step("Edit the webhook message", async () => {
		const updated = await alice({
			url: `/webhook/${webhookId}/${webhookToken}/message/${messageId}`,
			method: "PATCH",
			body: { content: "updated ahoy!" },
			status: 200,
		});
		assertEquals(updated.latest_version.content, "updated ahoy!");
	});

	await t.step("Delete the webhook message", async () => {
		await alice({
			url: `/webhook/${webhookId}/${webhookToken}/message/${messageId}`,
			method: "DELETE",
			status: 204,
		});

		// Verify deletion
		await alice({
			url: `/webhook/${webhookId}/${webhookToken}/message/${messageId}`,
			status: 404,
		});
	});

	await t.step("Slack returns plain ok and posts to the webhook channel", async () => {
		const url = `${BASE_URL}/api/v1/webhook/${webhookId}`;
		const post = (token: string, payload: unknown) =>
			fetch(`${url}/${token}/slack`, {
				method: "POST",
				headers: { "Content-Type": "application/json; charset=utf-8" },
				body: JSON.stringify(payload),
			});
		for (const payload of [{ text: "not sent" }, {}]) {
			const denied = await post("wrong", payload);
			await denied.text();
			assertEquals(denied.status, 404);
		}
		const invalid = await post(webhookToken, {});
		await invalid.text();
		assertEquals(invalid.status, 400);
		const sent = await post(webhookToken, {
			text: "Slack <@everyone>",
			username: "someone else",
			channel: "#elsewhere",
			attachments: [{ title: "Build", text: "done" }],
		});
		assertEquals(await sent.text(), "ok");
		assertEquals(sent.status, 200);
		assertEquals(sent.headers.get("content-type")?.split(";")[0], "text/plain");
		const messages = await alice({
			url: `/channel/${channelId}/message`,
			status: 200,
		});
		const message = messages.items.find((item: { latest_version: { content?: string } }) =>
			item.latest_version.content === "Slack <@everyone>"
		);
		assertEquals(message.author_id, webhookId);
		assertEquals(message.latest_version.mentions, undefined);
		assertEquals(message.latest_version.embeds[0].title, "Build");
	});

	await t.step("Alice deletes the webhook", async () => {
		await alice({
			url: `/webhook/${webhookId}`,
			method: "DELETE",
			status: 204,
		});

		// Verify deletion
		await alice({
			url: `/webhook/${webhookId}`,
			status: 404,
		});
	});
});
