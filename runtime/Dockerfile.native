FROM node:22-trixie@sha256:072889700aecef94c5cee46c6e60107cc2aaad9aa9e418ce05abaa1e85752ee3
ADD --checksum=sha256:c023b0091a4ecbd300f3dccdda38c65b325149569afd3b23878a151ee6372c12 https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-linux-arm64.tgz /tmp/codex.tgz
ADD --checksum=sha256:481284aeba50821b2ba3dbd10a9e94e348f85ccc3133b9b8b50ac80123693844 https://registry.npmjs.org/@anthropic-ai/claude-code-linux-arm64/-/claude-code-linux-arm64-2.1.358.tgz /tmp/claude.tgz
RUN mkdir /opt/codex && \
    tar -zxf /tmp/codex.tgz --strip-components=3 -C /opt/codex package/vendor/aarch64-unknown-linux-musl && \
    tar -zxf /tmp/claude.tgz --strip-components=1 -C /usr/local/bin package/claude && \
    chmod 755 /usr/local/bin/claude && rm /tmp/codex.tgz /tmp/claude.tgz
ENV PATH="/opt/codex/bin:/opt/codex/codex-path:${PATH}" DISABLE_AUTOUPDATER=1 CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1
USER 1000:1000
RUN codex --version && claude --version && python3 --version && git --version
