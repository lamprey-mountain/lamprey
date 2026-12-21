((compile, matchInput) => {
    const keys = ["protocol", "username", "password", "hostname", "port", "pathname", "search", "hash"];

    function normalize(input) {
        if (input === null || typeof input !== "object") return String(input);
        const init = {};
        for (const key of [...keys, "baseURL"]) {
            const value = input[key];
            if (value !== undefined) init[key] = String(value);
        }
        return init;
    }

    globalThis.URLPattern = class URLPattern {
        #components;

        constructor(input = {}, base, options = {}) {
            if (typeof base === "object" && base !== null) {
                options = base;
                base = undefined;
            }
            input = normalize(input);
            if (base !== undefined) base = String(base);
            const length = typeof input === "string" ? input.length
                : Object.values(input).reduce((sum, field) => sum + field.length, 0);
            if (length + (base?.length ?? 0) > 4096) throw new RangeError("URLPattern too long");
            const ignoreCase = Boolean(options?.ignoreCase);
            const components = compile(input, base, ignoreCase);
            this.#components = components;
            for (const key of keys) {
                const component = components[key];
                if (!component.regexpString) throw new TypeError("Invalid URL pattern");
                const fold = ignoreCase && ["pathname", "search", "hash"].includes(key);
                component.re = new RegExp(component.regexpString, fold ? "iu" : "u");
                Object.defineProperty(this, key, { value: component.patternString, enumerable: true });
            }
        }

        get hasRegExpGroups() { return this.#components.hasRegexpGroups; }
        test(input, base) { return this.exec(input, base) !== null; }
        exec(input = {}, base) {
            input = normalize(input);
            if (base !== undefined) base = String(base);
            const values = matchInput(input, base);
            if (values == null) return null;
            const result = { inputs: base === undefined ? [input] : [input, base] };
            for (const key of keys) {
                const component = this.#components[key];
                const matches = component.re.exec(values[key]);
                if (!matches) return null;
                // Create own data properties even for a group named __proto__.
                const groups = Object.fromEntries(
                    component.groupNameList.map((name, i) => [name, matches[i + 1]]),
                );
                result[key] = { input: values[key], groups };
            }
            return result;
        }
    };
})
