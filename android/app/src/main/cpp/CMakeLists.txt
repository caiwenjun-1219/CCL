cmake_minimum_required(VERSION 3.22.1)
project("ccljvm")

add_library(ccljvm SHARED jre_launcher.c)

find_library(LOG_LIBRARY log)
target_link_libraries(ccljvm ${LOG_LIBRARY} dl)
