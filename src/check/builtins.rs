//! Built-in functions and methods. Most map straight onto runtime functions and are
//! described by a tiny signature language:
//!   i int, f float, s string, b bool, v void, A..K type variables,
//!   L<T> List, M<K,V> Map, [T] array.

use super::expr::mk;
use super::*;

/// (name, runtime function, signature, appends source line, is a method of its first parameter)
pub type Entry = (&'static str, &'static str, &'static str, bool, bool);

pub const TABLE: &[Entry] = &[
    // math
    ("sin", "firefly_sin", "f->f", false, false),
    ("cos", "firefly_cos", "f->f", false, false),
    ("tan", "firefly_tan", "f->f", false, false),
    ("asin", "firefly_asin", "f->f", false, false),
    ("acos", "firefly_acos", "f->f", false, false),
    ("atan", "firefly_atan", "f->f", false, false),
    ("sinh", "firefly_sinh", "f->f", false, false),
    ("cosh", "firefly_cosh", "f->f", false, false),
    ("tanh", "firefly_tanh", "f->f", false, false),
    ("exp", "firefly_exp", "f->f", false, false),
    ("ln", "firefly_ln", "f->f", false, false),
    ("log10", "firefly_log10", "f->f", false, false),
    ("round", "firefly_round", "f->f", false, false),
    ("cbrt", "firefly_cbrt", "f->f", false, false),
    ("pow", "firefly_pow", "f,f->f", false, false),
    ("atan2", "firefly_atan2", "f,f->f", false, false),
    ("hypot", "firefly_hypot", "f,f->f", false, false),
    ("random_float", "firefly_rand", "->f", false, false),
    ("random_seed", "firefly_seed", "i->v", false, false),
    ("clock", "firefly_clock", "->f", false, false),
    // process / memory / io
    ("exit", "firefly_exit", "i->v", false, false),
    ("__set_exit_hook", "firefly_set_exit_hook", "z->v", false, false),
    ("flush", "firefly_flush", "->v", false, false),
    ("gc", "firefly_gc_collect", "->v", false, false),
    ("heap_bytes", "firefly_heap_bytes", "->i", false, false),
    ("args", "firefly_args", "->L<s>", false, false),
    ("file_exists", "firefly_file_exists", "s->b", false, false),
    ("last_error", "firefly_last_error", "->s", false, false),
    ("chr", "firefly_str_from_code", "i->s", false, false),
    ("__read_line", "firefly_read_line", "->s", false, false),
    ("__read_file", "firefly_read_file", "s->s", false, false),
    ("__write_file", "firefly_write_file", "s,s,b->b", false, false),
    // strings
    ("substr", "firefly_str_substr", "s,i,i->s", true, true),
    ("byte_len", "firefly_str_byte_len", "s->i", false, true),
    ("byte_at", "firefly_str_byte_at", "s,i->i", true, true),
    ("byte_slice", "firefly_str_byte_slice", "s,i,i->s", true, true),
    ("starts_with", "firefly_str_starts_with", "s,s->b", false, true),
    ("ends_with", "firefly_str_ends_with", "s,s->b", false, true),
    ("byte_find", "firefly_str_byte_find", "s,s,i->i", false, true),
    ("find_from", "firefly_str_find", "s,s,i->i", false, true),
    ("to_upper", "firefly_str_upper", "s->s", false, true),
    ("to_lower", "firefly_str_lower", "s->s", false, true),
    ("trim", "firefly_str_trim", "s->s", false, true),
    ("replace", "firefly_str_replace", "s,s,s->s", false, true),
    ("split", "firefly_str_split", "s,s->L<s>", false, true),
    ("char_at", "firefly_str_char_at", "s,i->s", true, true),
    ("code", "firefly_str_code", "s,i->i", true, true),
    ("repeat", "firefly_str_repeat", "s,i->s", false, true),
    ("is_int", "firefly_str_is_int", "s->b", false, true),
    ("__to_int", "firefly_str_to_int", "s->i", false, true),
    ("is_float", "firefly_str_is_float", "s->b", false, true),
    ("__to_float", "firefly_str_to_float", "s->f", false, true),
    // threads, time, environment
    ("__thread_spawn", "firefly_thread_spawn", "z->i", false, false),
    ("__thread_join", "firefly_thread_join", "i->v", false, false),
    ("yield_now", "firefly_thread_yield", "->v", false, false),
    ("sleep_ms", "firefly_thread_sleep_ms", "i->v", false, false),
    ("thread_id", "firefly_thread_current", "->i", false, false),
    ("__cond_new", "firefly_cond_new", "->i", false, false),
    ("__cond_wait", "firefly_cond_wait", "i->v", false, false),
    ("__cond_notify", "firefly_cond_notify_all", "i->v", false, false),
    ("stop_requested", "firefly_stop_requested", "->b", false, false),
    ("cpu_count", "firefly_cpu_count", "->i", false, false),
    ("now_ms", "firefly_now_ms", "->i", false, false),
    ("unix_time_ms", "firefly_unix_time_ms", "->i", false, false),
    // == section: stdlib extras (regex, compression, time zone) ==
    ("__local_offset_min", "firefly_local_offset_min", "i->i", false, false),
    ("__re_new", "firefly_re_new", "s->i", false, false),
    ("__re_free", "firefly_re_free", "i->v", false, false),
    ("__re_error", "firefly_re_error", "->s", false, false),
    ("__re_is_match", "firefly_re_is_match", "i,s->i", false, false),
    ("__re_find", "firefly_re_find", "i,s,i->L<i>", false, false),
    ("__re_find_all", "firefly_re_find_all", "i,s->L<s>", false, false),
    ("__re_captures", "firefly_re_captures", "i,s->L<s>", false, false),
    ("__re_names", "firefly_re_names", "i->L<s>", false, false),
    ("__re_replace", "firefly_re_replace", "i,s,s,i->s", false, false),
    ("__re_split", "firefly_re_split", "i,s->L<s>", false, false),
    ("__gzip", "firefly_gzip", "s,i->s", false, false),
    ("__gunzip", "firefly_gunzip", "s,i->s", false, false),
    ("__deflate", "firefly_deflate", "s,i->s", false, false),
    ("__inflate", "firefly_inflate", "s,i->s", false, false),
    ("env", "firefly_env_var", "s->s", false, false),
    ("arg_count", "firefly_args_count", "->i", false, false),
    ("arg", "firefly_arg", "i->s", false, false),
    ("char_list", "firefly_str_chars", "s->L<c>", false, true),
    ("__from_chars", "firefly_str_from_chars", "L<c>->s", false, false),
    // lists
    ("push", "firefly_list_push", "L<A>,A->v", false, true),
    ("reserve", "firefly_list_reserve", "L<A>,i->v", false, true),
    ("copy", "firefly_list_copy", "L<A>->L<A>", false, true),
    ("extend", "firefly_list_extend", "L<A>,L<A>->v", false, true),
    ("pop", "firefly_list_pop", "L<A>->A", true, true),
    ("insert", "firefly_list_insert", "L<A>,i,A->v", true, true),
    ("remove", "firefly_list_remove", "L<A>,i->A", true, true),
    ("clear", "firefly_list_clear", "L<A>->v", false, true),
    // maps
    ("has", "firefly_map_has", "M<A,B>,A->b", false, true),
    ("get", "firefly_map_get", "M<A,B>,A->B", true, true),
    ("__find", "firefly_map_find", "M<A,B>,A->i", false, true),
    ("__at", "firefly_map_at", "M<A,B>,i->B", false, true),
    ("set", "firefly_map_set", "M<A,B>,A,B->v", false, true),
    ("remove", "firefly_map_remove", "M<A,B>,A->b", false, true),
    ("clear", "firefly_map_clear", "M<A,B>->v", false, true),
    ("keys", "firefly_map_keys", "M<A,B>->L<A>", false, true),
    ("values", "firefly_map_values", "M<A,B>->L<B>", false, true),
    // arrays
    ("copy", "firefly_arr_copy", "[A]->[A]", false, true),
    // == section: threads/runtime ==
    ("__sync_new", "firefly_sync_new", "i->[i]", false, false),
    ("__mutex_lock", "firefly_mutex_lock", "[i]->v", false, false),
    ("__mutex_try_lock", "firefly_mutex_try_lock", "[i]->b", false, false),
    ("__mutex_unlock", "firefly_mutex_unlock", "[i]->v", false, false),
    ("__condvar_wait", "firefly_condvar_wait", "[i],[i]->v", false, false),
    ("__condvar_notify", "firefly_condvar_notify", "[i]->v", false, false),
    ("__condvar_notify_one", "firefly_condvar_notify_one", "[i]->v", false, false),
    ("__condvar_wait_ms", "firefly_condvar_wait_ms", "[i],[i],i->b", false, false),
    ("__task_spawn", "firefly_task_spawn", "z->i", false, false),
    ("__in_task", "firefly_in_task", "->b", false, false),
    ("__atomic_load", "firefly_atomic_load", "[i]->i", false, false),
    ("__atomic_store", "firefly_atomic_store", "[i],i->v", false, false),
    ("__atomic_add", "firefly_atomic_add", "[i],i->i", false, false),
    ("__atomic_swap", "firefly_atomic_swap", "[i],i->i", false, false),
    ("__atomic_cas", "firefly_atomic_cas", "[i],i,i->b", false, false),
    ("__thread_done", "firefly_thread_done", "i->b", false, false),
    ("gc_step", "firefly_gc_step", "i->b", false, false),
    ("gc_reset_stats", "firefly_gc_reset_stats", "->v", false, false),
    ("__gc_stats", "firefly_gc_stats", "->[i]", false, false),
    ("__gc_set_mode", "firefly_gc_set_mode", "i->b", false, false),
    ("__gc_set_pause_target_us", "firefly_gc_set_pause_target_us", "i->v", false, false),
    // == section: net/json/db ==
    ("__json_tree", "firefly_json_tree", "s->A", false, false),
    ("__json_text", "firefly_json_text", "A,i->s", false, false),
    ("__json_native", "firefly_json_native", "->b", false, false),
    ("__json_parse", "firefly_json_parse", "s,L<s>->L<i>", false, false),
    ("__json_error", "firefly_json_error", "->s", false, false),
    ("__json_quote", "firefly_json_quote", "s->s", false, false),
    ("__json_fmt_float", "firefly_json_fmt_float", "f->s", false, false),
    ("__list_part", "firefly_list_extend_part", "L<A>,L<A>,i,i->v", false, false),
    ("__bytes_copy", "firefly_bytes_copy", "[y],i,[y],i,i->v", true, false),
    ("__bytes_put_text", "firefly_bytes_put_text", "[y],i,s->v", true, false),
    ("__bytes_text", "firefly_bytes_text", "[y],i,i->s", true, false),
    ("__code_new", "firefly_code_new", "[y],i->p", true, false),
    ("__f32_from_bits", "firefly_f32_from_bits", "i->f", false, false),
    ("__f32_to_bits", "firefly_f32_to_bits", "f->i", false, false),
    ("__f64_from_bits", "firefly_f64_from_bits", "i->f", false, false),
    ("__f64_to_bits", "firefly_f64_to_bits", "f->i", false, false),
    ("concat_all", "firefly_str_concat_all", "L<s>->s", false, false),
    ("html_escape", "firefly_html_escape", "s->s", false, false),
    ("url_encode", "firefly_url_encode", "s->s", false, false),
    ("__url_decode", "firefly_url_decode", "s,b->s", false, false),
    ("__catch", "firefly_catch", "z->b", false, false),
    ("__fault_message", "firefly_fault_message", "->s", false, false),
    ("__fault_line", "firefly_fault_line", "->i", false, false),
    ("__refault", "firefly_refault", "s,i->v", false, false),
    ("__panic_message", "firefly_panic_message", "->s", false, false),
    ("eprint", "firefly_eprint", "s->v", false, false),
    ("__net_error", "firefly_net_error", "->s", false, false),
    ("__net_listen", "firefly_net_listen", "s,i->i", false, false),
    ("__net_local_port", "firefly_net_local_port", "i->i", false, false),
    ("__net_accept", "firefly_net_accept", "i->i", false, false),
    ("__net_connect", "firefly_net_connect", "s,i,i->i", false, false),
    ("__net_set_timeout", "firefly_net_set_timeout", "i,i->v", false, false),
    ("__net_peer", "firefly_net_peer", "i->s", false, false),
    ("__net_read", "firefly_net_read", "i,i->s", false, false),
    ("__net_read_line", "firefly_net_read_line", "i,i->s", false, false),
    ("__net_write", "firefly_net_write", "i,s->b", false, false),
    // == section: files, other programs, sockets ==
    ("__net_read_exact", "firefly_net_read_exact", "i,i->s", false, false),
    ("__net_finish", "firefly_net_finish", "i->v", false, false),
    ("__net_tls_client", "firefly_net_tls_client", "i,s->b", false, false),
    ("__net_tls_server", "firefly_net_tls_server", "i,i->b", false, false),
    ("__net_lookup", "firefly_net_lookup", "s->L<s>", false, false),
    ("__net_udp_bind", "firefly_net_udp_bind", "s,i->i", false, false),
    ("__net_udp_send", "firefly_net_udp_send", "i,s,i,s->b", false, false),
    ("__net_udp_recv", "firefly_net_udp_recv", "i,i->L<s>", false, false),
    ("__owns", "firefly_gc_owns", "A,i,i->v", false, false),
    ("__hash_mix", "firefly_hash_mix", "i,i->i", false, false),
    ("os_name", "firefly_os_name", "->s", false, false),
    ("cpu_arch", "firefly_cpu_arch", "->s", false, false),
    ("__fs_change", "firefly_fs_change", "i,s,s->b", false, false),
    ("__fs_path", "firefly_fs_path", "i,s->s", false, false),
    ("__fs_list", "firefly_fs_list", "s->L<s>", false, false),
    ("__fs_info", "firefly_fs_info", "s->L<i>", false, false),
    ("__fs_set_mode", "firefly_fs_set_mode", "s,i->b", false, false),
    ("__file_open", "firefly_file_open", "s,i->i", false, false),
    ("__file_read", "firefly_file_read", "i,i->s", false, false),
    ("__file_read_line", "firefly_file_read_line", "i->s", false, false),
    ("__file_write", "firefly_file_write", "i,s->b", false, false),
    ("__file_flush", "firefly_file_flush", "i,b->b", false, false),
    ("__file_seek", "firefly_file_seek", "i,i,i->i", false, false),
    ("__file_size", "firefly_file_size", "i->i", false, false),
    ("__file_resize", "firefly_file_resize", "i,i->b", false, false),
    ("__file_close", "firefly_file_close", "i->b", false, false),
    ("__proc_start", "firefly_proc_start", "L<s>,L<s>,s,i->i", false, false),
    ("__proc_pid", "firefly_proc_pid", "i->i", false, false),
    ("__proc_write", "firefly_proc_write", "i,s->b", false, false),
    ("__proc_close_input", "firefly_proc_close_input", "i->v", false, false),
    ("__proc_read", "firefly_proc_read", "i,i,i->s", false, false),
    ("__proc_wait", "firefly_proc_wait", "i,i->i", false, false),
    ("__proc_kill", "firefly_proc_kill", "i,b->v", false, false),
    ("__proc_free", "firefly_proc_free", "i->v", false, false),
    ("__proc_run", "firefly_proc_run", "L<s>,L<s>,s,s,i->L<s>", false, false),
    ("__net_close", "firefly_net_close", "i->v", false, false),
    ("__http_fetch", "firefly_http_fetch", "s,s,L<s>,s,i,i->L<s>", false, false),
    ("__http_open", "firefly_http_open", "s,s,L<s>,i,i->i", false, false),
    ("__http_send", "firefly_http_send", "i,s->b", false, false),
    ("__http_answer", "firefly_http_answer", "i->L<s>", false, false),
    ("__http_stream", "firefly_http_stream", "s,s,L<s>,s,i,i->L<s>", false, false),
    ("__http_read", "firefly_http_read", "i->L<s>", false, false),
    ("__http_close", "firefly_http_close", "i->v", false, false),
    ("join_url", "firefly_join_url", "s,s->s", false, false),
    ("http_date", "firefly_http_date", "->s", false, false),
    ("__db_error", "firefly_db_error", "->s", false, false),
    ("__db_open", "firefly_db_open", "s->i", false, false),
    ("__db_close", "firefly_db_close", "i->v", false, false),
    ("__db_exec", "firefly_db_exec", "i,s,L<i>,L<i>,L<s>->i", false, false),
    ("__db_exec_batch", "firefly_db_exec_batch", "i,s->b", false, false),
    ("__db_query", "firefly_db_query", "i,s,L<i>,L<i>,L<s>,L<s>->L<i>", false, false),
    ("__db_last_insert_id", "firefly_db_last_insert_id", "i->i", false, false),
    ("__db_changes", "firefly_db_changes", "i->i", false, false),
    ("__db_in_transaction", "firefly_db_in_transaction", "i->b", false, false),
    // backend (rt/src/backend): event-driven server, WebSocket, crypto/auth, PostgreSQL
    ("__srv_error", "firefly_net_srv_error", "->s", false, false),
    ("__srv_tls", "firefly_net_srv_tls", "s,s->i", false, false),
    ("__srv_start", "firefly_net_srv_start", "i,i,L<i>,L<s>->i", false, false),
    ("__srv_next", "firefly_net_srv_next", "i->L<s>", false, false),
    ("__srv_respond", "firefly_net_srv_respond", "i,i,s,b->v", false, false),
    ("__srv_begin", "firefly_net_srv_begin", "i,i,s,i->v", false, false),
    ("__srv_data", "firefly_net_srv_data", "i,i,s->b", false, false),
    ("__srv_end", "firefly_net_srv_end", "i,i,b->v", false, false),
    ("__srv_read", "firefly_net_srv_read", "i,i->L<s>", false, false),
    ("__srv_upgrade", "firefly_net_srv_upgrade", "i,i,s->v", false, false),
    ("__srv_done", "firefly_net_srv_done", "i,i->v", false, false),
    ("__srv_ws_accept", "firefly_net_srv_ws_accept", "s->s", false, false),
    ("__srv_ws_send", "firefly_net_srv_ws_send", "i,i,s,b->v", false, false),
    ("__srv_ws_ping", "firefly_net_srv_ws_ping", "i,i->v", false, false),
    ("__srv_ws_close", "firefly_net_srv_ws_close", "i,i,i,s->v", false, false),
    ("__srv_ws_join", "firefly_net_srv_ws_join", "i,i,s->v", false, false),
    ("__srv_ws_leave", "firefly_net_srv_ws_leave", "i,i,s->v", false, false),
    ("__srv_room_size", "firefly_net_srv_room_size", "i,s->i", false, false),
    ("__srv_ws_broadcast", "firefly_net_srv_ws_broadcast", "i,s,s,b,i->v", false, false),
    ("__srv_stop", "firefly_net_srv_stop", "i->v", false, false),
    ("__srv_wait", "firefly_net_srv_wait", "i->v", false, false),
    ("__srv_free", "firefly_net_srv_free", "i->v", false, false),
    ("__srv_saturated", "firefly_net_srv_saturated", "i->b", false, false),
    ("__srv_stats", "firefly_net_srv_stats", "i->L<i>", false, false),
    ("__wsc_open", "firefly_net_wsc_open", "s,z,L<s>->i", false, false),
    ("__wsc_send", "firefly_net_wsc_send", "i,s,b->b", false, false),
    ("__wsc_close", "firefly_net_wsc_close", "i,i,s->v", false, false),
    ("__wsc_next", "firefly_net_wsc_next", "->L<s>", false, false),
    ("__wsc_wait", "firefly_net_wsc_wait", "i->b", false, false),
    ("__wsc_pending", "firefly_net_wsc_pending", "->i", false, false),
    ("sha256", "firefly_crypto_sha256", "s->s", false, false),
    ("hmac_sha256", "firefly_crypto_hmac_sha256", "s,s->s", false, false),
    ("sha256_bytes", "firefly_crypto_sha256_raw", "s->s", false, false),
    ("hmac_sha256_bytes", "firefly_crypto_hmac_raw", "s,s->s", false, false),
    ("__b64_encode", "firefly_crypto_b64_encode", "s,b->s", false, false),
    ("__b64_decode", "firefly_crypto_b64_decode", "s->s", false, false),
    ("hex_encode", "firefly_crypto_hex", "s->s", false, false),
    ("random_bytes", "firefly_crypto_random_bytes", "i->s", false, false),
    ("secure_random_int", "firefly_crypto_random_int", "i,i->i", false, false),
    ("uuid", "firefly_crypto_uuid", "->s", false, false),
    ("constant_time_eq", "firefly_crypto_ct_eq", "s,s->b", false, false),
    ("__hash_password", "firefly_crypto_hash_password", "s->s", false, false),
    ("verify_password", "firefly_crypto_verify_password", "s,s->b", false, false),
    ("__encrypt", "firefly_crypto_encrypt", "s,s->s", false, false),
    ("__decrypt", "firefly_crypto_decrypt", "s,s->s", false, false),
    ("__sign", "firefly_crypto_sign", "s,s->s", false, false),
    ("__unsign", "firefly_crypto_unsign", "s,s->s", false, false),
    ("__rate_hit", "firefly_crypto_rate_hit", "s,i,i->i", false, false),
    ("__sql_error", "firefly_sql_error", "->s", false, false),
    ("__sql_connect", "firefly_sql_connect", "s,i->i", false, false),
    ("__sql_close", "firefly_sql_close", "i->v", false, false),
    ("__sql_exec", "firefly_sql_exec", "i,s,L<i>,L<i>,L<s>->i", false, false),
    ("__sql_script", "firefly_sql_script", "i,s->b", false, false),
    ("__sql_query", "firefly_sql_query", "i,s,L<i>,L<i>,L<s>,L<s>->L<i>", false, false),
    ("__sql_changes", "firefly_sql_changes", "->i", false, false),
    ("__sql_last_id", "firefly_sql_last_id", "->i", false, false),
    ("__sql_acquire", "firefly_sql_acquire", "i->i", false, false),
    ("__sql_release", "firefly_sql_release", "i->v", false, false),
    ("__sql_tx_status", "firefly_sql_tx_status", "i->i", false, false),
    ("__sql_stats", "firefly_sql_stats", "i->L<i>", false, false),
    // == section: gui ==
    ("__ui_run", "firefly_ui_run", "s,i,i,z->v", false, false),
    // component UI host protocol (std/app.ffx, docs/ui.md)
    ("__app_run", "firefly_app_run", "s,i,i,z->v", false, false),
    ("__app_commit", "firefly_app_commit", "s->v", false, false),
    ("__app_poll", "firefly_app_poll", "->s", false, false),
    ("__app_call", "firefly_app_call", "s,s->s", false, false),
    ("__ui_script", "firefly_ui_script", "s->v", false, false),
    ("__ui_heading", "firefly_ui_heading", "s->v", false, false),
    ("__ui_text", "firefly_ui_text", "s->v", false, false),
    ("__ui_button", "firefly_ui_button", "s->b", false, false),
    ("__ui_checkbox", "firefly_ui_checkbox", "s,b->b", false, false),
    ("__ui_slider", "firefly_ui_slider", "s,f,f,f->f", false, false),
    ("__ui_text_input", "firefly_ui_text_input", "s,s->s", false, false),
    ("__ui_select", "firefly_ui_select", "s,L<s>,i->i", false, false),
    ("__ui_radio", "firefly_ui_radio", "s,L<s>,i->i", false, false),
    ("__ui_separator", "firefly_ui_separator", "->v", false, false),
    ("__ui_spacer", "firefly_ui_spacer", "i->v", false, false),
    ("__ui_progress", "firefly_ui_progress", "f->v", false, false),
    ("__ui_begin_row", "firefly_ui_begin_row", "->v", false, false),
    ("__ui_begin_column", "firefly_ui_begin_column", "->v", false, false),
    ("__ui_end_group", "firefly_ui_end_group", "->v", false, false),
    ("__ui_request_redraw", "firefly_ui_request_redraw", "->v", false, false),
    ("__ui_close", "firefly_ui_close", "->v", false, false),
    ("__ui_set_dark", "firefly_ui_set_dark", "b->v", false, false),
    ("__ui_is_dark", "firefly_ui_is_dark", "->b", false, false),
    ("__ui_time", "firefly_ui_time", "->f", false, false),
    ("__ui_width", "firefly_ui_width", "->i", false, false),
    ("__ui_height", "firefly_ui_height", "->i", false, false),
    ("__ui_canvas", "firefly_ui_canvas", "i,i->i", false, false),
    ("__ui_cv_clear", "firefly_ui_cv_clear", "i,i->v", false, false),
    ("__ui_cv_line", "firefly_ui_cv_line", "i,f,f,f,f,i->v", false, false),
    ("__ui_cv_rect", "firefly_ui_cv_rect", "i,f,f,f,f,i->v", false, false),
    ("__ui_cv_fill_rect", "firefly_ui_cv_fill_rect", "i,f,f,f,f,i->v", false, false),
    ("__ui_cv_circle", "firefly_ui_cv_circle", "i,f,f,f,i->v", false, false),
    ("__ui_cv_fill_circle", "firefly_ui_cv_fill_circle", "i,f,f,f,i->v", false, false),
    ("__ui_cv_text", "firefly_ui_cv_text", "i,f,f,s,i->v", false, false),
    ("__ui_cv_polyline", "firefly_ui_cv_polyline", "i,[f],[f],i->v", false, false),
    ("__ui_cv_mouse_x", "firefly_ui_cv_mouse_x", "i->f", false, false),
    ("__ui_cv_mouse_y", "firefly_ui_cv_mouse_y", "i->f", false, false),
    ("__ui_cv_down", "firefly_ui_cv_down", "i->b", false, false),
    // == section: gfx (docs/gfx.md) ==
    ("__gfx_image_diff", "firefly_gfx_image_diff", "s,s,i->f", false, false),
    ("__gfx_open", "firefly_gfx_open", "s,i,i,i,i->v", false, false),
    ("__gfx_virtual", "firefly_gfx_virtual", "i,i->v", false, false),
    ("__gfx_script", "firefly_gfx_script", "s->v", false, false),
    ("__gfx_poll", "firefly_gfx_poll", "->b", false, false),
    ("__gfx_dt", "firefly_gfx_dt", "->f", false, false),
    ("__gfx_end_update", "firefly_gfx_end_update", "->v", false, false),
    ("__gfx_present", "firefly_gfx_present", "->v", false, false),
    ("__gfx_shutdown", "firefly_gfx_shutdown", "->v", false, false),
    ("__gfx_quit", "firefly_gfx_quit", "->v", false, false),
    ("__gfx_time", "firefly_gfx_time", "->f", false, false),
    ("__gfx_fps", "firefly_gfx_fps", "->f", false, false),
    ("__gfx_frame", "firefly_gfx_frame", "->i", false, false),
    ("__gfx_size", "firefly_gfx_size", "i->f", false, false),
    ("__gfx_set_title", "firefly_gfx_set_title", "s->v", false, false),
    ("__gfx_set_fullscreen", "firefly_gfx_set_fullscreen", "b->v", false, false),
    ("__gfx_set_vsync", "firefly_gfx_set_vsync", "b->v", false, false),
    ("__gfx_stat", "firefly_gfx_stat", "s->i", false, false),
    ("__gfx_gpu_name", "firefly_gfx_gpu_name", "->s", false, false),
    ("__gfx_key", "firefly_gfx_key", "s,i->b", false, false),
    ("__gfx_text", "firefly_gfx_text", "->s", false, false),
    ("__gfx_mouse", "firefly_gfx_mouse", "i->f", false, false),
    ("__gfx_button", "firefly_gfx_button", "i,i->b", false, false),
    ("__gfx_cursor", "firefly_gfx_cursor", "i->v", false, false),
    ("__gfx_pad_count", "firefly_gfx_pad_count", "->i", false, false),
    ("__gfx_pad_button", "firefly_gfx_pad_button", "i,s,i->b", false, false),
    ("__gfx_pad_axis", "firefly_gfx_pad_axis", "i,s->f", false, false),
    ("__gfx_pad_name", "firefly_gfx_pad_name", "i->s", false, false),
    ("__gfx_texture_load", "firefly_gfx_texture_load", "s->i", false, false),
    ("__gfx_texture_pixels", "firefly_gfx_texture_pixels", "i,i,[i]->i", false, false),
    ("__gfx_texture_size", "firefly_gfx_texture_size", "i,i->i", false, false),
    ("__gfx_texture_filter", "firefly_gfx_texture_filter", "i,b->v", false, false),
    ("__gfx_target_create", "firefly_gfx_target_create", "i,i->i", false, false),
    ("__gfx_font_load", "firefly_gfx_font_load", "s->i", false, false),
    ("__gfx_text_size", "firefly_gfx_text_size", "i,s,f,i->f", false, false),
    ("__gfx_mesh_primitive", "firefly_gfx_mesh_primitive", "s,i->i", false, false),
    ("__gfx_mesh_create", "firefly_gfx_mesh_create", "[f],[i],b->i", false, false),
    ("__gfx_mesh_info", "firefly_gfx_mesh_info", "i,i->i", false, false),
    ("__gfx_material_create", "firefly_gfx_material_create", "->i", false, false),
    ("__gfx_material_set", "firefly_gfx_material_set", "i,s,f->v", false, false),
    ("__gfx_material_color", "firefly_gfx_material_color", "i,s,i->v", false, false),
    ("__gfx_material_texture", "firefly_gfx_material_texture", "i,i->v", false, false),
    ("__gfx_material_shader", "firefly_gfx_material_shader", "i,i->v", false, false),
    ("__gfx_shader_create", "firefly_gfx_shader_create", "s->i", false, false),
    ("__gfx_clear", "firefly_gfx_clear", "i->v", false, false),
    ("__gfx_layer", "firefly_gfx_layer", "i->v", false, false),
    ("__gfx_blend", "firefly_gfx_blend", "i->v", false, false),
    ("__gfx_camera2d", "firefly_gfx_camera2d", "f,f,f,f->v", false, false),
    ("__gfx_camera_reset", "firefly_gfx_camera_reset", "->v", false, false),
    ("__gfx_begin_target", "firefly_gfx_begin_target", "i->v", false, false),
    ("__gfx_end_target", "firefly_gfx_end_target", "->v", false, false),
    ("__gfx_sprite", "firefly_gfx_sprite", "i,f,f,f,f,f,f,f,f,f,f,f,i,i->v", false, false),
    ("__gfx_rect", "firefly_gfx_rect", "f,f,f,f,f,f,f,i->v", false, false),
    ("__gfx_circle", "firefly_gfx_circle", "f,f,f,i,f->v", false, false),
    ("__gfx_line", "firefly_gfx_line", "f,f,f,f,f,i->v", false, false),
    ("__gfx_poly", "firefly_gfx_poly", "[f],[f],i->v", false, false),
    ("__gfx_text_draw", "firefly_gfx_text_draw", "i,s,f,f,f,i->v", false, false),
    ("__gfx_camera3d", "firefly_gfx_camera3d", "f,f,f,f,f,f,f,f,f,f,f,f,f->v", false, false),
    ("__gfx_sky", "firefly_gfx_sky", "i,i,i->v", false, false),
    ("__gfx_ambient", "firefly_gfx_ambient", "i,f->v", false, false),
    ("__gfx_dir_light", "firefly_gfx_dir_light", "f,f,f,i,f,b->v", false, false),
    ("__gfx_point_light", "firefly_gfx_point_light", "f,f,f,i,f,f->v", false, false),
    ("__gfx_shadow_area", "firefly_gfx_shadow_area", "f->v", false, false),
    ("__gfx_draw_trs", "firefly_gfx_draw_trs", "i,i,f,f,f,f,f,f,f,f,f,f,i->v", false, false),
    ("__gfx_draw_matrix", "firefly_gfx_draw_matrix", "i,i,[f],i->v", false, false),
    ("__gfx_draw_instances", "firefly_gfx_draw_instances", "i,i,[f],i->v", false, false),
    ("__gfx_line3d", "firefly_gfx_line3d", "f,f,f,f,f,f,i->v", false, false),
    ("__gfx_trs_matrix", "firefly_gfx_trs_matrix", "[f],[f],f,f,f,f,f,f,f,f,f,f->v", false, false),
    ("__gfx_project", "firefly_gfx_project", "f,f,f,i->f", false, false),
    ("__gfx_run_async", "firefly_gfx_run_async", "z->b", false, false),
    ("__gfx_texture_bytes", "firefly_gfx_texture_bytes", "s,s->i", false, false),
    ("__gfx_texture_reload", "firefly_gfx_texture_reload", "i,s->b", false, false),
    ("__gfx_mesh_skin", "firefly_gfx_mesh_skin", "i,[f]->v", false, false),
    ("__gfx_draw_skinned", "firefly_gfx_draw_skinned", "i,i,[f],[f],i->v", false, false),
    // == section: game assets + audio (docs/games.md) ==
    ("__asset_read", "firefly_asset_read", "s->s", false, false),
    ("__asset_resolve", "firefly_asset_resolve", "s->s", false, false),
    ("__asset_mtime", "firefly_asset_mtime", "s->i", false, false),
    ("__bytes_b64", "firefly_bytes_b64", "s->s", false, false),
    ("__audio_load", "firefly_audio_load", "s,b->i", false, false),
    ("__audio_samples", "firefly_audio_samples", "[f],i,i->i", false, false),
    ("__audio_play", "firefly_audio_play", "i,i,f,f,f,b->i", false, false),
    ("__audio_voice", "firefly_audio_voice", "i,i,f->v", false, false),
    ("__audio_voice_state", "firefly_audio_voice_state", "i->i", false, false),
    ("__audio_bus", "firefly_audio_bus", "i,f->v", false, false),
    ("__audio_info", "firefly_audio_info", "i,i->f", false, false),
    ("__audio_advance", "firefly_audio_advance", "f->v", false, false),
    // == section: wasm/web ==
    ("__fetch_start", "firefly_fetch_start", "s,s,L<s>,s,z,b->i", false, false),
    ("__fetch_next", "firefly_fetch_next", "->L<s>", false, false),
    ("__fetch_inflight", "firefly_fetch_inflight", "->i", false, false),
    // == section: language/tooling ==
    ("__panic_at", "firefly_panic", "s,i->v", false, false),
    ("__test_mark", "firefly_test_mark", "s->v", false, false),
    ("__trace_text", "firefly_trace_text", "->s", false, false),
    ("__now_ns", "firefly_now_ns", "->i", false, false),
    ("__keep", "firefly_keep", "A->v", false, false),
    ("__cov_start", "firefly_cov_start", "i->v", false, false),
    ("__cov_hit", "firefly_cov_hit", "i->v", false, false),
    ("__cov_save", "firefly_cov_save", "->v", false, false),
    ("__keep_exception", "firefly_keep_exception", "A->v", false, false),
    ("__take_exception", "firefly_take_exception", "A->A", false, false),
    ("__panic_uncaught", "firefly_panic_uncaught", "s,i->v", false, false),
    ("__trace_throw", "firefly_trace_throw", "->v", false, false),
];

pub(super) const HAND_CODED: &[&str] = &[
    "print", "write", "len", "str", "repr", "hash_of", "fmt", "int", "float", "sqrt", "floor", "ceil", "abs", "min", "max", "sum",
    "dot", "copy", "panic", "__tz_data", "__is_null", "__arr_alloc", "__at", "__put", "__sort_fast", "__filled",
    "alloc", "load_int", "store_int", "load_byte", "store_byte", "load_float", "store_float", "addr_of",
    "load_i32", "store_i32", "load_f32", "store_f32", "load_ptr", "store_ptr", "from_cstr", "to_cstr", "c_alloc", "c_free",
    "make_code", "call_code", "free_code", "embed",
];

impl Checker {
    fn sig_ty(&mut self, cs: &[char], i: &mut usize, vars: &mut HashMap<char, Ty>) -> Ty {
        let c = cs[*i];
        *i += 1;
        match c {
            'i' => Ty::Int,
            'c' => Ty::Char,
            'z' => Ty::Fn(vec![], Box::new(Ty::Void)),
            'f' => Ty::Float,
            's' => Ty::Str,
            'b' => Ty::Bool,
            'v' => Ty::Void,
            'y' => Ty::Sized(Sk::U8),
            'p' => Ty::Sized(Sk::Ptr),
            'L' => {
                *i += 1; // <
                let t = self.sig_ty(cs, i, vars);
                *i += 1; // >
                Ty::List(Box::new(t))
            }
            'M' => {
                *i += 1;
                let k = self.sig_ty(cs, i, vars);
                *i += 1; // ,
                let v = self.sig_ty(cs, i, vars);
                *i += 1;
                Ty::Map(Box::new(k), Box::new(v))
            }
            '[' => {
                let t = self.sig_ty(cs, i, vars);
                *i += 1;
                Ty::Array(Box::new(t))
            }
            v if v.is_ascii_uppercase() => {
                if let Some(t) = vars.get(&v) {
                    t.clone()
                } else {
                    let t = self.fresh();
                    vars.insert(v, t.clone());
                    t
                }
            }
            other => panic!("bad builtin signature character '{other}'"),
        }
    }

    pub fn parse_sig(&mut self, sig: &str) -> (Vec<Ty>, Ty) {
        let (p, r) = sig.split_once("->").expect("signature has ->");
        let mut vars = HashMap::new();
        let mut params = Vec::new();
        if !p.is_empty() {
            // split on top-level commas
            let mut depth = 0;
            let mut cur = String::new();
            for ch in p.chars() {
                match ch {
                    '<' | '[' => depth += 1,
                    '>' | ']' => depth -= 1,
                    _ => {}
                }
                if ch == ',' && depth == 0 {
                    let cs: Vec<char> = cur.chars().collect();
                    params.push(self.sig_ty(&cs, &mut 0, &mut vars));
                    cur.clear();
                } else {
                    cur.push(ch);
                }
            }
            let cs: Vec<char> = cur.chars().collect();
            params.push(self.sig_ty(&cs, &mut 0, &mut vars));
        }
        let cs: Vec<char> = r.chars().collect();
        let ret = self.sig_ty(&cs, &mut 0, &mut vars);
        (params, ret)
    }

    /// Find a table method for a receiver type.
    pub fn builtin_method(&mut self, recv: &Ty, name: &str) -> Option<(usize, Vec<Ty>, Ty)> {
        for (i, e) in TABLE.iter().enumerate() {
            if e.4 && e.0 == name {
                let (ps, r) = self.parse_sig(e.2);
                if self.try_unify(&ps[0], recv) {
                    return Some((i, ps, r));
                }
            }
        }
        None
    }

    /// Build the runtime call for a table entry from checked arguments.
    pub fn table_call(&mut self, entry: usize, ret: Ty, args: Vec<TExpr>, line: u32) -> TExpr {
        let e = &TABLE[entry];
        mk(TK::Intr(Intr::Rt(e.1, e.3), args), ret, line)
    }

    pub fn is_builtin_name(&self, name: &str) -> bool {
        HAND_CODED.contains(&name) || TABLE.iter().any(|e| !e.4 && e.0 == name)
    }

    /// Check a call to a built-in function by name; `Ok(None)` if `name` is not one.
    pub fn check_builtin_call(
        &mut self,
        name: &str,
        args: &[Arg],
        line: u32,
        col: u32,
        want: Option<&Ty>,
    ) -> Result<Option<TExpr>> {
        if !self.is_builtin_name(name) {
            return Ok(None);
        }
        // These skip checks, because the standard library has made sure of what they need: with
        // `__at` any program could read and write anywhere in its memory.
        if name.starts_with("__") && line >> 20 != 1 && self.ctx().unsafe_depth == 0 {
            return err(line, col, format!("'{name}' belongs to the inside of the standard library and does not check what it is given; it can only be used inside an `unsafe {{ }}` block"));
        }
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            return err(a.value.line, a.value.col, format!("built-in function '{name}' takes positional arguments"));
        }
        const DUAL_FNS: &[&str] =
            &["sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "exp", "ln", "log10", "sqrt", "abs"];
        if args.len() == 1 && DUAL_FNS.contains(&name) {
            // number-like types (Dual, Var, HyperDual, user types with `__lift_T`) use their own
            // derivative-aware method of the same name
            let probe = self.check_expr(&args[0].value, Some(&Ty::Float))?;
            if matches!(self.shallow(&probe.ty), Ty::Adt(ref n, ref a) if a.is_empty() && self.free_fns.contains_key(&format!("__lift_{n}"))) {
                let dt = self.shallow(&probe.ty);
                if let Some((decl, vars)) = self.find_method(&dt, name) {
                    let (targs, _, ret) = self.decl_sig(decl, vars)?;
                    return Ok(Some(mk(TK::Call(FnRef::Pending(decl, targs), vec![probe]), ret, line)));
                }
            }
        }
        let n = args.len();
        let arity = |k: usize| -> Result<()> {
            if n != k {
                err(line, col, format!("'{name}' expects {k} argument(s), but {n} were given"))
            } else {
                Ok(())
            }
        };
        let r = match name {
            "print" | "write" => {
                let mut xs = Vec::new();
                for a in args {
                    let t = self.check_expr(&a.value, None)?;
                    if matches!(self.shallow(&t.ty), Ty::Void) {
                        return err(a.value.line, a.value.col, "cannot print a void value");
                    }
                    xs.push(t);
                }
                mk(TK::Intr(Intr::Print { newline: name == "print" }, xs), Ty::Void, line)
            }
            "len" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                let (a, c) = (args[0].value.line, args[0].value.col);
                match self.shallow(&x.ty) {
                    Ty::Array(_) => mk(TK::Intr(Intr::ArrLen, vec![x]), Ty::Int, line),
                    Ty::List(_) => mk(TK::Intr(Intr::ListLen, vec![x]), Ty::Int, line),
                    Ty::Str => mk(TK::Intr(Intr::StrLen, vec![x]), Ty::Int, line),
                    Ty::Map(..) => mk(TK::Intr(Intr::Rt("firefly_map_len", false), vec![x]), Ty::Int, line),
                    t => return err(a, c, format!("len() needs an array, list, string or map, found {}", self.show(&t))),
                }
            }
            "str" | "repr" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                if matches!(self.shallow(&x.ty), Ty::Void) {
                    return err(args[0].value.line, args[0].value.col, "cannot convert a void value to a string");
                }
                mk(TK::Intr(Intr::ToStr(name == "repr"), vec![x]), Ty::Str, line)
            }
            "fmt" => {
                arity(2)?;
                let x = self.check_to(&args[0].value, &Ty::Float)?;
                let d = self.check_to(&args[1].value, &Ty::Int)?;
                mk(TK::Intr(Intr::Rt("firefly_str_fmt_float", false), vec![x, d]), Ty::Str, line)
            }
            "int" | "float" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                let t = self.shallow(&x.ty);
                let (a, c) = (args[0].value.line, args[0].value.col);
                match (name, t) {
                    ("int", Ty::Int) | ("float", Ty::Float) => x,
                    ("int", Ty::Float) => mk(TK::FloatToInt(Box::new(x)), Ty::Int, line),
                    ("float", Ty::Int) => mk(TK::IntToFloat(Box::new(x)), Ty::Float, line),
                    ("int", Ty::Bool) => mk(
                        TK::If(Box::new(x), Box::new(mk(TK::Int(1), Ty::Int, line)), Box::new(mk(TK::Int(0), Ty::Int, line))),
                        Ty::Int,
                        line,
                    ),
                    (_, Ty::Str) => {
                        return err(a, c, format!("use parse_{name}(s) to convert a string to a number"));
                    }
                    (_, t) => return err(a, c, format!("cannot convert {} to {name}", self.show(&t))),
                }
            }
            "sqrt" | "floor" | "ceil" => {
                arity(1)?;
                let probe = self.check_expr(&args[0].value, Some(&Ty::Float))?;
                let k = match name {
                    "sqrt" => Intr::Sqrt,
                    "floor" => Intr::Floor,
                    _ => Intr::Ceil,
                };
                if let Ty::Unit(d) = self.shallow(&probe.ty) {
                    // sqrt halves the exponents; floor/ceil keep the unit
                    let rd: Vec<(String, i32)> = if name == "sqrt" {
                        if d.iter().any(|(_, e)| e % 2 != 0) {
                            return err(line, col, format!("cannot take the square root of a quantity in {}: its exponents are odd", self.show(&Ty::Unit(d.clone()))));
                        }
                        d.iter().map(|(n, e)| (n.clone(), e / 2)).collect()
                    } else {
                        d
                    };
                    return Ok(Some(mk(TK::Intr(k, vec![probe]), super::units::unit_ty(super::units::norm(rd)), line)));
                }
                let x = self.coerce(probe, &Ty::Float, args[0].value.line, args[0].value.col)?;
                mk(TK::Intr(k, vec![x]), Ty::Float, line)
            }
            "abs" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                match self.shallow(&x.ty) {
                    t @ (Ty::Int | Ty::Float | Ty::F32 | Ty::Unit(_)) => mk(TK::Intr(Intr::Abs, vec![x]), t, line),
                    t @ Ty::Sized(k) if k.signed() => mk(TK::Intr(Intr::Abs, vec![x]), t, line),
                    t => return err(args[0].value.line, args[0].value.col, format!("abs() needs a number, found {}", self.show(&t))),
                }
            }
            "min" | "max" => {
                arity(2)?;
                let a = self.check_expr(&args[0].value, None)?;
                let b = self.check_expr(&args[1].value, None)?;
                let (mut a, mut b) = (a, b);
                let (mut ta, mut tb) = (self.shallow(&a.ty), self.shallow(&b.ty));
                if matches!(ta, Ty::Sized(_) | Ty::F32) && matches!(tb, Ty::Int | Ty::Float) {
                    b = self.lit_retype(b, &ta, line, col)?;
                    tb = self.shallow(&b.ty);
                } else if matches!(tb, Ty::Sized(_) | Ty::F32) && matches!(ta, Ty::Int | Ty::Float) {
                    a = self.lit_retype(a, &tb, line, col)?;
                    ta = self.shallow(&a.ty);
                }
                if ta == tb && ta.is_numeric() && !ta.is_num() && !matches!(ta, Ty::Unit(_)) || matches!((&ta, &tb), (Ty::Unit(a), Ty::Unit(b)) if a == b) {
                    return Ok(Some(mk(TK::Intr(if name == "min" { Intr::Min } else { Intr::Max }, vec![a, b]), ta, line)));
                }
                if !(ta.is_num() && tb.is_num()) {
                    return err(
                        line,
                        col,
                        format!("{name}() needs two numbers, found {} and {}", self.show(&ta), self.show(&tb)),
                    );
                }
                let (a, b, t) = self.promote(a, b);
                mk(TK::Intr(if name == "min" { Intr::Min } else { Intr::Max }, vec![a, b]), t, line)
            }
            "sum" | "copy" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                let t = self.shallow(&x.ty);
                let (a, c) = (args[0].value.line, args[0].value.col);
                match (name, &t) {
                    ("copy", Ty::Array(_)) => mk(TK::Intr(Intr::Rt("firefly_arr_copy", false), vec![x]), t.clone(), line),
                    ("sum", Ty::Array(el)) => match self.shallow(el) {
                        Ty::Int => mk(TK::Intr(Intr::Rt("firefly_sum_i", true), vec![x]), Ty::Int, line),
                        Ty::Float => mk(TK::Intr(Intr::Rt("firefly_sum_f", false), vec![x]), Ty::Float, line),
                        _ => return err(a, c, "sum() needs an int[] or float[]"),
                    },
                    (_, Ty::List(_)) => {
                        // lists: the same as calling the list's own method (`xs.sum()`, `xs.copy()`)
                        let call = Expr { kind: ExprKind::MethodCall { recv: Box::new(args[0].value.clone()), name: name.to_string(), args: vec![] }, line: args[0].value.line, col: args[0].value.col };
                        return self.check_expr(&call, None).map(Some);
                    }
                    _ => return err(a, c, format!("{name}() needs an array or a list, found {}", self.show(&t))),
                }
            }
            "dot" => {
                arity(2)?;
                let x = self.check_expr(&args[0].value, None)?;
                let y = self.check_expr(&args[1].value, Some(&x.ty))?;
                let (tx, ty_) = (self.shallow(&x.ty), self.shallow(&y.ty));
                match (&tx, &ty_) {
                    (Ty::Array(a), Ty::Array(b)) if self.shallow(a) == self.shallow(b) => match self.shallow(a) {
                        Ty::Int => mk(TK::Intr(Intr::Rt("firefly_dot_i", true), vec![x, y]), Ty::Int, line),
                        Ty::Float => mk(TK::Intr(Intr::Rt("firefly_dot_f", true), vec![x, y]), Ty::Float, line),
                        _ => return err(line, col, "dot() needs int[] or float[] arguments"),
                    },
                    _ => {
                        return err(
                            line,
                            col,
                            format!("dot() needs two arrays of the same type, found {} and {}", self.show(&tx), self.show(&ty_)),
                        )
                    }
                }
            }
            "hash_of" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                mk(TK::Intr(Intr::HashOp, vec![x]), Ty::Int, line)
            }
            "panic" => {
                arity(1)?;
                let m = self.check_to(&args[0].value, &Ty::Str)?;
                mk(TK::Intr(Intr::Panic, vec![m]), Ty::Never, line)
            }
            "__tz_data" => {
                arity(0)?;
                mk(TK::Str(include_str!("../std/timezones.txt").into()), Ty::Str, line)
            }
            "__is_null" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                mk(TK::Intr(Intr::IsNull, vec![x]), Ty::Bool, line)
            }
            // list access without a bounds check, for library code that has made sure of the index
            "__at" | "__put" => {
                arity(if name == "__at" { 2 } else { 3 })?;
                let x = self.check_expr(&args[0].value, None)?;
                let Ty::List(el) = self.shallow(&x.ty) else {
                    return err(args[0].value.line, args[0].value.col, format!("{name}() needs a list"));
                };
                let i = self.check_to(&args[1].value, &Ty::Int)?;
                let i = mk(TK::InBounds(Box::new(i)), Ty::Int, line);
                if name == "__at" {
                    mk(TK::Intr(Intr::ListGet, vec![x, i]), *el, line)
                } else {
                    let v = self.check_to(&args[2].value, &el)?;
                    mk(TK::Intr(Intr::ListSet, vec![x, i, v]), Ty::Void, line)
                }
            }
            // `__filled(xs, n)`: the first n elements have been written with `__put`
            "__filled" => {
                arity(2)?;
                let x = self.check_expr(&args[0].value, None)?;
                let n = self.check_to(&args[1].value, &Ty::Int)?;
                mk(TK::Intr(Intr::Rt("firefly_list_filled", false), vec![x, n]), Ty::Void, line)
            }
            // the contents of a file, read while compiling (see embed.rs)
            "embed" => {
                arity(1)?;
                let ExprKind::Str(path) = &args[0].value.kind else {
                    return err(args[0].value.line, args[0].value.col, "`embed` reads the file while compiling, so the path must be a plain text in quotes, without `{...}`");
                };
                let data = match crate::embed::find(line >> 20, path) {
                    Ok(d) => d,
                    Err(e) => return err(args[0].value.line, args[0].value.col, format!("cannot embed '{path}': {e}")),
                };
                let (text, coded) = crate::embed::as_text(&data);
                let text = mk(TK::Str(text), Ty::Str, line);
                if coded { mk(TK::Intr(Intr::Rt("firefly_embedded", false), vec![text]), Ty::Str, line) } else { text }
            }
            "__sort_fast" => {
                arity(1)?;
                let x = self.check_expr(&args[0].value, None)?;
                mk(TK::Intr(Intr::ListSort, vec![x]), Ty::Bool, line)
            }
            "__arr_alloc" => {
                arity(1)?;
                let n = self.check_to(&args[0].value, &Ty::Int)?;
                let el = self.fresh();
                let t = Ty::Array(Box::new(el));
                if let Some(w) = want {
                    self.try_unify(&t, w);
                }
                mk(TK::Intr(Intr::ArrNew, vec![n]), t, line)
            }
            "alloc" | "load_int" | "store_int" | "load_byte" | "store_byte" | "load_float" | "store_float" | "addr_of" | "load_i32"
            | "store_i32" | "load_f32" | "store_f32" | "load_ptr" | "store_ptr" | "from_cstr" | "to_cstr" | "c_alloc" | "c_free" | "make_code" | "call_code" | "free_code" => {
                if self.ctx().unsafe_depth == 0 {
                    return err(line, col, format!("'{name}' is a raw-memory operation; it can only be used inside an `unsafe {{ }}` block"));
                }
                let intr = |rt: &'static str| Intr::Rt(rt, false);
                let ptr = Ty::Sized(Sk::Ptr);
                let int = |v: i64| mk(TK::Int(v), Ty::Int, line);
                match name {
                    "load_i32" | "load_ptr" | "load_f32" => {
                        arity(2)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        let o = self.check_to(&args[1].value, &Ty::Int)?;
                        return Ok(Some(match name {
                            "load_i32" => {
                                let l = mk(TK::Intr(intr("firefly_ffi_load"), vec![p, o, int(5)]), Ty::Int, line);
                                mk(TK::Conv(Box::new(l)), Ty::Sized(Sk::I32), line)
                            }
                            "load_ptr" => {
                                let l = mk(TK::Intr(intr("firefly_ffi_load"), vec![p, o, int(7)]), Ty::Int, line);
                                mk(TK::Conv(Box::new(l)), ptr, line)
                            }
                            _ => mk(TK::Intr(intr("firefly_ffi_loadf"), vec![p, o, int(8)]), Ty::F32, line),
                        }));
                    }
                    "store_i32" | "store_ptr" | "store_f32" => {
                        arity(3)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        let o = self.check_to(&args[1].value, &Ty::Int)?;
                        return Ok(Some(match name {
                            "store_f32" => {
                                let v = self.check_to(&args[2].value, &Ty::F32)?;
                                mk(TK::Intr(intr("firefly_ffi_storef"), vec![p, o, int(8), v]), Ty::Void, line)
                            }
                            _ => {
                                let (vt, k) = if name == "store_i32" { (Ty::Sized(Sk::I32), 5) } else { (ptr, 7) };
                                let v = self.check_to(&args[2].value, &vt)?;
                                mk(TK::Intr(intr("firefly_ffi_store"), vec![p, o, int(k), v]), Ty::Void, line)
                            }
                        }));
                    }
                    "from_cstr" => {
                        arity(1)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        return Ok(Some(mk(TK::Intr(intr("firefly_ffi_str"), vec![p]), Ty::Str, line)));
                    }
                    "to_cstr" => {
                        arity(1)?;
                        let s = self.check_to(&args[0].value, &Ty::Str)?;
                        return Ok(Some(mk(TK::Intr(intr("firefly_ffi_cstr"), vec![s]), ptr, line)));
                    }
                    "c_alloc" => {
                        arity(1)?;
                        let n = self.check_to(&args[0].value, &Ty::Int)?;
                        return Ok(Some(mk(TK::Intr(intr("firefly_ffi_calloc"), vec![n]), ptr, line)));
                    }
                    "c_free" => {
                        arity(1)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        return Ok(Some(mk(TK::Intr(intr("firefly_ffi_free"), vec![p]), Ty::Void, line)));
                    }
                    "make_code" => {
                        arity(1)?;
                        let b = self.check_to(&args[0].value, &Ty::Adt("Bytes".into(), vec![]))?;
                        return Ok(Some(self.serde_call("__make_code", vec![b], line)?));
                    }
                    "call_code" => {
                        if args.is_empty() || args.len() > 9 {
                            return err(line, col, "'call_code' expects the address of the code and up to 8 arguments for it");
                        }
                        let mut xs = vec![self.check_to(&args[0].value, &ptr)?, int(args.len() as i64 - 1)];
                        for a in &args[1..] {
                            let v = self.check_expr(&a.value, None)?;
                            let t = self.shallow(&v.ty);
                            if !matches!(t, Ty::Int | Ty::Bool | Ty::Char | Ty::Sized(_) | Ty::Var(_)) {
                                return err(a.value.line, a.value.col, format!("code called at an address takes whole numbers and addresses, not {} (`to_bits()` makes an int of a float)", self.show(&t)));
                            }
                            xs.push(if t == Ty::Int { v } else if matches!(t, Ty::Var(_)) { self.coerce(v, &Ty::Int, a.value.line, a.value.col)? } else { mk(TK::Conv(Box::new(v)), Ty::Int, line) });
                        }
                        xs.resize_with(10, || int(0));
                        return Ok(Some(mk(TK::Intr(Intr::Rt("firefly_code_call", true), xs), Ty::Int, line)));
                    }
                    "free_code" => {
                        arity(1)?;
                        let p = self.check_to(&args[0].value, &ptr)?;
                        return Ok(Some(mk(TK::Intr(Intr::Rt("firefly_code_free", true), vec![p]), Ty::Void, line)));
                    }
                    _ => {}
                }
                match name {
                    "alloc" => {
                        arity(1)?;
                        let n = self.check_to(&args[0].value, &Ty::Int)?;
                        let scan = mk(TK::Int(0), Ty::Int, line);
                        mk(TK::Intr(intr("firefly_raw_alloc"), vec![n, scan]), Ty::Sized(Sk::Ptr), line)
                    }
                    "addr_of" => {
                        arity(1)?;
                        // the raw address of a heap value (string, array, list, object)
                        let v = self.check_expr(&args[0].value, None)?;
                        mk(TK::Intr(Intr::Rt("firefly_identity", false), vec![v]), Ty::Sized(Sk::Ptr), line)
                    }
                    "load_int" | "load_byte" => {
                        arity(2)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        let o = self.check_to(&args[1].value, &Ty::Int)?;
                        let rt = if name == "load_int" { "firefly_load64" } else { "firefly_load8" };
                        mk(TK::Intr(intr(rt), vec![p, o]), Ty::Int, line)
                    }
                    "load_float" => {
                        arity(2)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        let o = self.check_to(&args[1].value, &Ty::Int)?;
                        mk(TK::Intr(intr("firefly_loadf64"), vec![p, o]), Ty::Float, line)
                    }
                    "store_int" | "store_byte" => {
                        arity(3)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        let o = self.check_to(&args[1].value, &Ty::Int)?;
                        let v = self.check_to(&args[2].value, &Ty::Int)?;
                        let rt = if name == "store_int" { "firefly_store64" } else { "firefly_store8" };
                        mk(TK::Intr(intr(rt), vec![p, o, v]), Ty::Void, line)
                    }
                    _ => {
                        arity(3)?;
                        let p = self.check_to(&args[0].value, &Ty::Int)?;
                        let o = self.check_to(&args[1].value, &Ty::Int)?;
                        let v = self.check_to(&args[2].value, &Ty::Float)?;
                        mk(TK::Intr(intr("firefly_storef64"), vec![p, o, v]), Ty::Void, line)
                    }
                }
            }
            _ => {
                // table-driven free function
                let idx = TABLE.iter().position(|e| !e.4 && e.0 == name).unwrap();
                let (ps, ret) = self.parse_sig(TABLE[idx].2);
                arity(ps.len())?;
                let mut xs = Vec::new();
                for (a, p) in args.iter().zip(&ps) {
                    xs.push(self.check_to(&a.value, p)?);
                }
                self.table_call(idx, ret, xs, line)
            }
        };
        Ok(Some(r))
    }

    /// Promote two numeric operands to a common type.
    pub fn promote(&mut self, a: TExpr, b: TExpr) -> (TExpr, TExpr, Ty) {
        let (ta, tb) = (self.shallow(&a.ty), self.shallow(&b.ty));
        match (ta, tb) {
            (Ty::Int, Ty::Float) => {
                let l = a.line;
                (mk(TK::IntToFloat(Box::new(a)), Ty::Float, l), b, Ty::Float)
            }
            (Ty::Float, Ty::Int) => {
                let l = b.line;
                (a, mk(TK::IntToFloat(Box::new(b)), Ty::Float, l), Ty::Float)
            }
            (t, _) => (a, b, t),
        }
    }
}

/// Names of every built-in free function (for editor completion).
pub(crate) fn builtin_names() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = HAND_CODED.to_vec();
    for e in TABLE {
        if !e.4 && !e.0.starts_with("__") && !v.contains(&e.0) {
            v.push(e.0);
        }
    }
    v.retain(|n| !n.starts_with("__"));
    v
}

/// Is there a built-in function of this name, for the library or for everybody?
#[cfg(test)]
pub fn is_builtin(name: &str) -> bool {
    TABLE.iter().any(|e| e.0 == name)
}
