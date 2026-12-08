PKG_CONFIG ?= pkg-config
OUT ?= klisp_consumer_pkgconfig
WARNINGS ?= -Wall -Wextra -Werror -pedantic
RPATH_FLAGS ?= $$($(PKG_CONFIG) --variable=rpath_flags klisp)

source := $(dir $(lastword $(MAKEFILE_LIST)))main.c
compile = $(CC) -std=c99 $(WARNINGS) $$($(PKG_CONFIG) --cflags klisp) $(source)

.PHONY: shared static

shared:
	$(PKG_CONFIG) --exists --print-errors klisp
	$(compile) $$($(PKG_CONFIG) --libs klisp) $(RPATH_FLAGS) -o $(OUT)

static:
	$(PKG_CONFIG) --exists --print-errors klisp
	$(compile) "$$($(PKG_CONFIG) --variable=libdir klisp)/libklisp_capi.a" \
	  $$($(PKG_CONFIG) --static --libs-only-l klisp | sed 's/-lklisp_capi//') -o $(OUT)
