IMAGE ?= bond-engine:latest

.PHONY: build build-native run test bench docker-build docker-run

build:
	cargo build --release --locked

# Optional: tune for this machine's CPU (binary may not run on older CPUs).
build-native:
	RUSTFLAGS="-C target-cpu=native" cargo build --release --locked

# One command: build release and price the bundled sample data.
run: build
	./target/release/bond-engine price --input data/sample_bonds.csv --holidays data/holidays_in.txt

test:
	cargo test --release --locked

bench:
	cargo bench

docker-build:
	docker build -t $(IMAGE) .

docker-run:
	docker run --rm $(IMAGE)
