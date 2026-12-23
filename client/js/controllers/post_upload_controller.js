"use strict";

const api = require("../api.js");
const router = require("../router.js");
const uri = require("../util/uri.js");
const misc = require("../util/misc.js");
const progress = require("../util/progress.js");
const topNavigation = require("../models/top_navigation.js");
const Post = require("../models/post.js");
const Tag = require("../models/tag.js");
const TagList = require("../models/tag_list.js");
const PostUploadView = require("../views/post_upload_view.js");
const EmptyView = require("../views/empty_view.js");

const suggestionPollInterval = 3000;
const suggestionPollLimit = 100;
const suggestionLookupBatch = 20;

const genericErrorMessage =
    "One or more posts needs your attention; " +
    'click "resume upload" when you\'re ready.';

class PostUploadController {
    constructor() {
        this._lastCancellablePromise = null;

        if (!api.hasPrivilege("post_create")) {
            this._view = new EmptyView();
            this._view.showError("You don't have privileges to upload posts.");
            return;
        }

        topNavigation.activate("upload");
        topNavigation.setTitle("Upload");
        this._view = new PostUploadView({
            canUploadAnonymously: api.hasPrivilege("post_create_anonymous"),
            canViewPosts: api.hasPrivilege("post_view"),
            enableSafety: api.safetyEnabled(),
            canSuggestTags: api.canSuggestTags(),
        });
        this._view.addEventListener("change", (e) => this._evtChange(e));
        this._view.addEventListener("submit", (e) => this._evtSubmit(e));
        this._view.addEventListener("cancel", (e) => this._evtCancel(e));
        this._view.addEventListener("suggest", (e) => this._evtSuggest(e));
    }

    _evtChange(e) {
        if (e.detail.uploadables.length) {
            misc.enableExitConfirmation();
        } else {
            misc.disableExitConfirmation();
            this._view.clearMessages();
        }
    }

    _evtCancel(e) {
        if (this._lastCancellablePromise) {
            this._lastCancellablePromise.abort();
        }
    }

    _evtSubmit(e) {
        this._view.disableForm();
        this._view.clearMessages();
        let anyFailures = false;

        e.detail.uploadables
            .reduce(
                (promise, uploadable) =>
                    promise.then(() =>
                        this._uploadSinglePost(
                            uploadable,
                            e.detail.skipDuplicates,
                            e.detail.alwaysUploadSimilar,
                            e.detail.similarityThreshold
                        ).catch((error) => {
                            anyFailures = true;
                            if (error.uploadable) {
                                if (error.similarPosts) {
                                    error.uploadable.lookalikes =
                                        error.similarPosts;
                                    this._view.updateUploadable(
                                        error.uploadable
                                    );
                                    this._view.showInfo(
                                        error.message,
                                        error.uploadable
                                    );
                                } else {
                                    this._view.showError(
                                        error.message,
                                        error.uploadable
                                    );
                                }
                            } else {
                                this._view.showError(
                                    error.message,
                                    uploadable
                                );
                            }
                            if (e.detail.pauseRemainOnError) {
                                return Promise.reject();
                            }
                        })
                    ),
                Promise.resolve()
            )
            .then(() => {
                if (anyFailures) {
                    return Promise.reject();
                }
            })
            .then(
                () => {
                    this._view.clearMessages();
                    misc.disableExitConfirmation();
                    const ctx = router.show(uri.formatClientLink("posts"));
                    ctx.controller.showSuccess("Posts uploaded.");
                },
                (error) => {
                    this._view.showError(genericErrorMessage);
                    this._view.enableForm();
                }
            );
    }

    _uploadSinglePost(
        uploadable,
        skipDuplicates,
        alwaysUploadSimilar,
        similarityThreshold
    ) {
        progress.start();
        let reverseSearchPromise = Promise.resolve();
        if (!uploadable.lookalikesConfirmed) {
            reverseSearchPromise = Post.reverseSearch(
                uploadable.url || uploadable.file,
                similarityThreshold
            );
        }
        this._lastCancellablePromise = reverseSearchPromise;

        return reverseSearchPromise
            .then((searchResult) => {
                if (searchResult) {
                    // notify about exact duplicate
                    if (searchResult.exactPost) {
                        if (skipDuplicates) {
                            this._view.removeUploadable(uploadable);
                            return Promise.resolve();
                        } else {
                            let error = new Error(
                                "Post already uploaded " +
                                `(@${searchResult.exactPost.id})`
                            );
                            error.uploadable = uploadable;
                            return Promise.reject(error);
                        }
                    }

                    // notify about similar posts
                    if (
                        searchResult.similarPosts.length &&
                        !alwaysUploadSimilar
                    ) {
                        let error = new Error(
                            `Found ${searchResult.similarPosts.length} similar ` +
                            "posts.\nYou can resume or discard this upload."
                        );
                        error.uploadable = uploadable;
                        error.similarPosts = searchResult.similarPosts;
                        return Promise.reject(error);
                    }
                }

                // no duplicates, proceed with saving
                let post = this._uploadableToPost(uploadable);
                let savePromise = post.save(uploadable.anonymous).then(() => {
                    this._view.removeUploadable(uploadable);
                    return Promise.resolve();
                });
                this._lastCancellablePromise = savePromise;
                return savePromise;
            })
            .then(
                (result) => {
                    progress.done();
                    return Promise.resolve(result);
                },
                (error) => {
                    error.uploadable = uploadable;
                    progress.done();
                    return Promise.reject(error);
                }
            );
    }

    _evtSuggest(e) {
        const uploadable = e.detail.uploadable;
        if (uploadable.suggestion && uploadable.suggestion.state === "queued") {
            return;
        }
        uploadable.suggestion = { state: "queued" };
        this._view.updateSuggestion(uploadable);
        Post.suggestTags(uploadable.url || uploadable.file, uploadable.url)
            .then((response) => this._awaitSuggestion(uploadable, response, 0))
            .then((response) => this._describeSuggestion(response))
            .then(
                (suggestion) => {
                    uploadable.suggestion = suggestion;
                },
                (error) => {
                    uploadable.suggestion = {
                        state: "failed",
                        error: error.message,
                    };
                }
            )
            .then(() => this._view.updateSuggestion(uploadable));
    }

    _awaitSuggestion(uploadable, response, attempt) {
        if (response.state === "failed") {
            return Promise.reject(
                new Error(response.error || "the tagger gave no answer")
            );
        }
        if (response.state !== "queued") {
            return Promise.resolve(response);
        }
        if (attempt >= suggestionPollLimit) {
            return Promise.reject(new Error("the tagger took too long"));
        }
        if (!uploadable.rowNode || !uploadable.rowNode.isConnected) {
            return Promise.reject(new Error("the upload was removed"));
        }
        uploadable.suggestion = { state: "queued", ahead: response.ahead };
        this._view.updateSuggestion(uploadable);
        return new Promise((resolve) =>
            setTimeout(resolve, suggestionPollInterval)
        )
            .then(() => Post.getTagSuggestion(response.id))
            .then((next) =>
                this._awaitSuggestion(uploadable, next, attempt + 1)
            );
    }

    _describeSuggestion(response) {
        const wanted = new Map();
        for (let [list, unsure] of [
            [response.tags, false],
            [response.maybe, true],
        ]) {
            for (let tag of list) {
                if (!wanted.has(tag.name.toLowerCase())) {
                    wanted.set(tag.name.toLowerCase(), {
                        name: tag.name,
                        unsure: unsure,
                    });
                }
            }
        }

        const names = [...wanted.values()].map((tag) => tag.name);
        const batches = [];
        for (let i = 0; i < names.length; i += suggestionLookupBatch) {
            batches.push(names.slice(i, i + suggestionLookupBatch));
        }
        const known = new Map();
        return batches
            .reduce(
                (promise, batch) =>
                    promise
                        .then(() =>
                            TagList.search(
                                batch.map(misc.escapeSearchTerm).join(","),
                                0,
                                100,
                                ["names", "category"],
                                { noProgress: true }
                            )
                        )
                        .then((found) => {
                            for (let tag of found.results) {
                                for (let name of tag.names) {
                                    known.set(name.toLowerCase(), tag);
                                }
                            }
                        }),
                Promise.resolve()
            )
            .then(() => ({
                state: "done",
                scene: response.scene,
                wanted: response.wanted,
                tags: [...wanted.entries()].map(([key, tag]) => {
                    const match = known.get(key);
                    return {
                        name: match ? match.names[0] : tag.name,
                        category: match ? match.category : null,
                        className: misc.makeCssName(
                            match ? match.category : "unknown",
                            "tag"
                        ),
                        exists: !!match,
                        unsure: tag.unsure,
                        accepted: !tag.unsure,
                    };
                }),
            }));
    }

    _uploadableToPost(uploadable) {
        let post = new Post();
        post.safety = uploadable.safety;
        post.flags = uploadable.flags;
        for (let tagName of uploadable.tags) {
            const tag = new Tag();
            tag.names = [tagName];
            post.tags.add(tag);
        }
        post.relations = uploadable.relations;
        post.newContent = uploadable.url || uploadable.file;
        // if uploadable.source is ever going to be a valid field (e.g when setting source directly in the upload window)
        // you'll need to change the line below to `post.source = uploadable.source || uploadable.url;`
        if (uploadable.url) {
            post.source = uploadable.url;
        }
        return post;
    }
}

module.exports = (router) => {
    router.enter(["upload"], (ctx, next) => {
        ctx.controller = new PostUploadController();
    });
};
