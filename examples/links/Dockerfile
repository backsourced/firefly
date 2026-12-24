# The first image builds the program, the second one only holds it.
FROM debian:13-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl gcc libc6-dev
RUN curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
WORKDIR /app
COPY firefly.toml ./
COPY src ./src
RUN /root/.firefly/bin/firefly build -o links

FROM debian:13-slim
RUN useradd --system --create-home --home-dir /data links
COPY --from=build /app/links /usr/local/bin/links
USER links
WORKDIR /data
VOLUME /data
EXPOSE 8080
CMD ["links"]
