(({ disturbed, teeBytes, blobSource }, decode, encode) => {
    for (const { prototype } of [Headers, FormData]) {
        Object.assign(prototype, {
            [Symbol.iterator]: prototype.entries,
            *keys() { for (const [name] of this) yield name; },
            *values() { for (const [, value] of this) yield value; },
            forEach(callback, thisArg) {
                for (const [name, value] of this) callback.call(thisArg, value, name, this);
            },
        });
    }

    function check(stream) {
        if (stream?.locked || disturbed(stream)) throw new TypeError("Body is locked or used");
    }

    async function* multipart(chunks) {
        for (const chunk of chunks) yield* chunk.stream();
    }

    function extract(body, headers, transfer) {
        if (body == null) return null;
        if (body instanceof ReadableStream) {
            check(body);
            return transfer ? forward(body) : body;
        }
        let type, stream;
        if (body instanceof FormData) {
            const [contentType, chunks] = encode(body);
            type = contentType;
            stream = chunks.length === 1 ? chunks[0].stream() : ReadableStream.from(multipart(chunks));
        } else if (body instanceof Blob) {
            type = body.type;
            stream = body.stream();
        } else {
            if (!(body instanceof ArrayBuffer) && !ArrayBuffer.isView(body)) {
                type = body instanceof URLSearchParams
                    ? "application/x-www-form-urlencoded;charset=UTF-8" : "text/plain;charset=UTF-8";
                body = String(body);
            }
            stream = new Blob([body]).stream();
        }
        if (type && !headers.has("content-type")) headers.set("content-type", type);
        return stream;
    }

    // Transfer a Request body, rather than teeing it. Start the first read
    // synchronously so the old body is disturbed before the constructor returns.
    function forward(stream) {
        const reader = stream.getReader();
        let finished = false;
        async function read(controller) {
            try {
                const { done, value } = await reader.read();
                if (finished) return;
                if (!done) {
                    controller.enqueue(value);
                    return;
                }
                controller.close();
            } catch (error) {
                if (finished) return;
                controller.error(error);
            }
            finished = true;
            reader.releaseLock();
        }
        return new ReadableStream({
            start: read,
            pull: read,
            cancel(reason) {
                if (finished) return;
                finished = true;
                try { return reader.cancel(reason); }
                finally { reader.releaseLock(); }
            },
        }, { highWaterMark: 0 });
    }

    async function consume(stream) {
        if (!stream) return new Blob();
        check(stream);
        const source = blobSource(stream);
        if (source) {
            await stream.cancel(); // claim untouched native bytes without pulling them through JS
            return source;
        }
        const chunks = [];
        for await (const chunk of stream) {
            if (!(chunk instanceof Uint8Array)) throw new TypeError("Expected byte stream");
            chunks.push(chunk);
        }
        return new Blob(chunks);
    }

    for (const { prototype } of [Request, Response]) {
        Object.defineProperty(prototype, "bodyUsed", { get() { return disturbed(this.body); } });
        Object.assign(prototype, {
            async bytes() { return (await consume(this.body)).bytes(); },
            async arrayBuffer() { return (await consume(this.body)).arrayBuffer(); },
            async text() {
                const blob = await consume(this.body);
                return (await blob.text()).replace(/^\uFEFF/, "");
            },
            async json() { return JSON.parse(await this.text()); },
            async formData() { return decode(await consume(this.body), this.headers.get("content-type") ?? ""); },
            async blob() {
                const blob = await consume(this.body);
                return blob.slice(0, blob.size, this.headers.get("content-type") ?? "");
            },
        });
    }
    return {
        extract, consume,
        tee(stream) { check(stream); return teeBytes(stream); },
        signal(value, inherited) {
            if (value === undefined) value = inherited;
            if (value == null) return new AbortController().signal;
            if (!(value instanceof AbortSignal)) throw new TypeError("Invalid signal");
            return value;
        },
    };
})
