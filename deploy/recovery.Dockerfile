FROM postgres:17-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends restic openssh-client \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /ops
USER postgres
ENTRYPOINT []
