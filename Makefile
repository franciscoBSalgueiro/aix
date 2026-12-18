PROJ_DIR := $(dir $(abspath $(lastword $(MAKEFILE_LIST))))

# Configuration of extension
EXT_NAME=aixchess
EXT_CONFIG=${PROJ_DIR}extension_config.cmake

ifneq (,$(filter linux_amd64% windows_amd64%,$(DUCKDB_PLATFORM)))
override DUCKDB_PREBUILT_LIBRARY :=
override DUCKDB_PREBUILT_EXTENSIONS :=
EXT_RELEASE_FLAGS += -DDUCKDB_OPTIMIZATION_PROFILE=NONE
endif

# Include the Makefile from extension-ci-tools
include extension-ci-tools/makefiles/duckdb_extension.Makefile
