import type { VoidProps } from "solid-js";
import { usePreferences } from "@/api";
import { type ChatCtx, useCtx } from "@/app/context";
import { tick } from "@/hooks/tick";
import { createTooltip } from "./Tooltip";

export function timeAgo(date: Date): string {
	const diff = Date.now() - +date;
	const fmt = new Intl.RelativeTimeFormat("en", {
		style: "long",
		numeric: "auto",
	});

	const MS_MINUTE = 1000 * 60;
	const MS_HOUR = MS_MINUTE * 60;
	const MS_DAY = MS_HOUR * 24;
	const MS_WEEK = MS_DAY * 7;
	const MS_MONTH = MS_DAY * 30;

	if (diff < 0) {
		const absDiff = Math.abs(diff);
		if (absDiff < MS_MINUTE) {
			return "now";
		}
		if (absDiff < MS_HOUR) {
			return fmt.format(Math.round(absDiff / MS_MINUTE), "minute");
		}
		if (absDiff < MS_DAY) {
			return fmt.format(Math.round(absDiff / MS_HOUR), "hour");
		}
		if (absDiff < MS_WEEK) {
			return fmt.format(Math.round(absDiff / MS_DAY), "day");
		}
		if (absDiff < MS_MONTH) {
			return fmt.format(Math.round(absDiff / MS_WEEK), "week");
		}
		if (absDiff < MS_DAY * 365) {
			return fmt.format(Math.round(absDiff / MS_MONTH), "month");
		}

		return "far later";
	}

	if (diff < MS_MINUTE) return "now";
	if (diff < MS_HOUR) {
		return fmt.format(-Math.round(diff / MS_MINUTE), "minute");
	}
	if (diff < MS_DAY) {
		return fmt.format(-Math.round(diff / MS_HOUR), "hour");
	}
	if (diff < MS_WEEK) {
		return fmt.format(-Math.round(diff / MS_DAY), "day");
	}
	if (diff < MS_MONTH) {
		return fmt.format(-Math.round(diff / MS_WEEK), "week");
	}
	if (diff < MS_DAY * 365) {
		return fmt.format(-Math.round(diff / MS_MONTH), "month");
	}
	return "long ago"; // fixme: i18n
}

export function timeDuration(date: Date): string {
	const diff = Math.abs(+date - Date.now());
	const MS_MINUTE = 1000 * 60;
	const MS_HOUR = MS_MINUTE * 60;
	const MS_DAY = MS_HOUR * 24;
	const MS_WEEK = MS_DAY * 7;
	const MS_MONTH = MS_DAY * 30;
	const MS_YEAR = MS_DAY * 365;

	const plural = (n: number, unit: string) =>
		`${n} ${unit}${n === 1 ? "" : "s"}`;

	if (diff < MS_MINUTE) return "less than a minute";
	if (diff < MS_HOUR) return plural(Math.round(diff / MS_MINUTE), "minute");
	if (diff < MS_DAY) return plural(Math.round(diff / MS_HOUR), "hour");
	if (diff < MS_WEEK) return plural(Math.round(diff / MS_DAY), "day");
	if (diff < MS_MONTH) return plural(Math.round(diff / MS_WEEK), "week");
	if (diff < MS_YEAR) return plural(Math.round(diff / MS_MONTH), "month");
	return plural(Math.round(diff / MS_YEAR), "year");
}

export function formatTime(
	date: Date,
	format: TimeFormat,
	timeFormatPref?: string,
): string {
	// TODO: proper i18n support

	const TWENTYFOUR_HOUR =
		timeFormatPref === "24h" ||
		(timeFormatPref !== "12h" &&
			new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions()
				.hourCycle === "h24");

	switch (format) {
		case "relative":
			return timeAgo(date);
		case "duration":
			return timeDuration(date);
		case "time":
			return `${TWENTYFOUR_HOUR ? date.getHours() : date.getHours() % 12 || 12}:${date.getMinutes().toString().padStart(2, "0")}`;
		case "full":
			return new Intl.DateTimeFormat(undefined, {
				dateStyle: "medium",
				timeStyle: "medium",
				hour12: !TWENTYFOUR_HOUR,
			}).format(date);
	}
}

function formatShortTime(date: Date, t: ChatCtx["t"]) {
	const minutes = Math.floor((Date.now() - date.getTime()) / 60000);
	if (minutes < 1) return t("time_short.now");
	if (minutes < 60) return t("time_short.minute", { count: minutes });
	if (minutes < 1440)
		return t("time_short.hour", { count: Math.floor(minutes / 60) });
	const days = Math.floor(minutes / 1440);
	if (days < 7) return t("time_short.day", { count: days });
	if (days < 365) return t("time_short.week", { count: Math.floor(days / 7) });
	return t("time_short.year", { count: Math.floor(days / 365) });
}

type TimeFormat = "relative" | "duration" | "time" | "full";

type TimeProps = {
	animGroup?: string;
	class?: string;
	format?: TimeFormat | "short";
} & ({ ts: number } | { date: Date });

export function Time(props: VoidProps<TimeProps>) {
	const { t } = useCtx();
	const preferences = usePreferences();
	const prefs = preferences.useRead();

	const date = () => ("date" in props ? props.date : new Date(props.ts));

	const tooltip = createTooltip({
		animGroup: props.animGroup,
		placement: "left-start",
		tip: () => date().toDateString(),
	});

	return (
		<time
			datetime={date().toISOString()}
			class={`time ${props.class ?? ""}`}
			ref={tooltip.content}
		>
			{
				(tick(),
				props.format === "short"
					? formatShortTime(date(), t)
					: formatTime(
							date(),
							props.format ?? "relative",
							prefs.frontend.time_format,
						))
			}
		</time>
	);
}
