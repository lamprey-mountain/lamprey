((parse, serialize) => {
    const readSearch = Object.getOwnPropertyDescriptor(URL.prototype, "search").get;
    const linked = new WeakMap();
    const owner = Symbol();

    class URLSearchParams {
        #url;
        #last;
        #list;

        constructor(init = "", url) {
            if (init === owner) {
                this.#url = url;
            } else if (init != null && typeof init === "object") {
                const pairs = init[Symbol.iterator] ? init : Object.entries(init);
                this.#list = Array.from(pairs, (entry) => {
                    const pair = Array.from(entry, String);
                    if (pair.length !== 2) throw new TypeError("Expected a pair");
                    return pair;
                });
            } else {
                this.#list = parse(String(init).replace(/^\?/, ""));
            }
        }

        // The URL may have changed through either href or search since the last read.
        #pairs() {
            if (this.#url && this.#last !== this.#url.search) {
                this.#last = this.#url.search;
                this.#list = parse(this.#last.slice(1));
            }
            return this.#list;
        }

        #update() {
            if (this.#url) {
                this.#url.search = serialize(this.#list);
                this.#last = this.#url.search;
            }
        }

        get size() { return this.#pairs().length; }
        append(name, value) {
            const pair = [String(name), String(value)];
            this.#pairs().push(pair);
            this.#update();
        }
        delete(name, value) {
            name = String(name);
            if (value !== undefined) value = String(value);
            this.#list = this.#pairs().filter(([k, v]) => k !== name || (value !== undefined && v !== value));
            this.#update();
        }
        get(name) {
            name = String(name);
            return this.#pairs().find(([k]) => k === name)?.[1] ?? null;
        }
        getAll(name) {
            name = String(name);
            return this.#pairs().filter(([k]) => k === name).map(([, v]) => v);
        }
        has(name, value) {
            name = String(name);
            if (value !== undefined) value = String(value);
            return this.#pairs().some(([k, v]) => k === name && (value === undefined || v === value));
        }
        set(name, value) {
            name = String(name);
            value = String(value);
            const pairs = this.#pairs();
            const index = pairs.findIndex(([k]) => k === name);
            if (index === -1) pairs.push([name, value]);
            else {
                pairs[index][1] = value;
                this.#list = pairs.filter(([k], i) => k !== name || i === index);
            }
            this.#update();
        }
        sort() {
            this.#pairs().sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
            this.#update();
        }
        *entries() {
            for (let i = 0; i < this.size; i++) yield [...this.#list[i]];
        }
        *keys() { for (const [k] of this) yield k; }
        *values() { for (const [, v] of this) yield v; }
        [Symbol.iterator]() { return this.entries(); }
        forEach(callback, thisArg) {
            for (const [key, value] of this) callback.call(thisArg, value, key, this);
        }
        toString() { return serialize(this.#pairs()); }
    }

    Object.defineProperty(URL.prototype, "searchParams", {
        enumerable: true, configurable: true,
        get() {
            if (!linked.has(this)) {
                readSearch.call(this); // native URL brand check before caching
                linked.set(this, new URLSearchParams(owner, this));
            }
            return linked.get(this);
        },
    });
    globalThis.URLSearchParams = URLSearchParams;
})
