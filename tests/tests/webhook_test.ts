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

	await t.step("Get the webhook-sent message", async () => {
		const message = await alice({
			url: `/webhook/${webhookId}/${webhookToken}/message/${messageId}`,
			status: 200,
		});
		assertEquals(message.latest_version.content, "ahoy from webhook!");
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
