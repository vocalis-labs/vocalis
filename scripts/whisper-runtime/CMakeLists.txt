# One self-contained whisper.dll for Vocalis's local engine: whisper.cpp and
# ggml linked in statically, with the C runtime inside (/MT) and no OpenMP, so
# it needs nothing beyond Windows itself. build.ps1 builds one per CPU level.
cmake_minimum_required(VERSION 3.20)
project(vocalis_whisper C CXX)

set(WHISPER_SRC "" CACHE PATH "whisper.cpp source tree")
if(NOT WHISPER_SRC)
  message(FATAL_ERROR "Set -DWHISPER_SRC=<whisper.cpp checkout>")
endif()

set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(WHISPER_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(WHISPER_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(WHISPER_BUILD_SERVER OFF CACHE BOOL "" FORCE)
set(WHISPER_SDL2 OFF CACHE BOOL "" FORCE)
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
set(GGML_BACKEND_DL OFF CACHE BOOL "" FORCE)
add_subdirectory(${WHISPER_SRC} whisper EXCLUDE_FROM_ALL)

add_library(vocalis_whisper SHARED stub.c exports.def)
target_link_libraries(vocalis_whisper PRIVATE whisper)
set_target_properties(vocalis_whisper PROPERTIES OUTPUT_NAME whisper)
