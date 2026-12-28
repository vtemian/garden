FROM node:22-trixie@sha256:072889700aecef94c5cee46c6e60107cc2aaad9aa9e418ce05abaa1e85752ee3
ADD --checksum=sha256:3faec8796c792c4bdc9f84259646ea86b5f396c030b83ddc1d9cd51bb0308586 https://github.com/ggml-org/llama.cpp/releases/download/b13751/llama-b13751-bin-ubuntu-arm64.tar.gz /tmp/llama.tar.gz
ADD --checksum=sha256:c023b0091a4ecbd300f3dccdda38c65b325149569afd3b23878a151ee6372c12 https://registry.npmjs.org/@openai/codex/-/codex-0.180.0-linux-arm64.tgz /tmp/codex.tgz
RUN mkdir /opt/llama /opt/codex && \
    tar -zxf /tmp/llama.tar.gz --strip-components=1 -C /opt/llama && \
    tar -zxf /tmp/codex.tgz --strip-components=3 -C /opt/codex package/vendor/aarch64-unknown-linux-musl && \
    rm /tmp/llama.tar.gz /tmp/codex.tgz
ENV PATH="/opt/llama:/opt/codex/bin:/opt/codex/codex-path:${PATH}" LD_LIBRARY_PATH=/opt/llama
USER 1000:1000
RUN llama-server --version && codex --version && python3 --version && git --version
