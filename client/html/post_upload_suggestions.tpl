<div class='suggested-tags-content'>
    <% if (!ctx.uploadable.suggestion) { %>
        <button type='button' class='suggest-tags'>Suggest tags</button>
    <% } else if (ctx.uploadable.suggestion.state === 'queued') { %>
        <span class='suggestion-status'>
            Looking at this upload&hellip;
            <% if (ctx.uploadable.suggestion.ahead) { %>
                (<%- ctx.uploadable.suggestion.ahead %> ahead of it)
            <% } %>
        </span>
    <% } else if (ctx.uploadable.suggestion.state === 'failed') { %>
        <span class='suggestion-status'>No suggestions: <%- ctx.uploadable.suggestion.error %></span>
        <button type='button' class='suggest-tags'>Try again</button>
    <% } else { %>
        <% if (ctx.uploadable.suggestion.scene) { %>
            <p class='suggestion-scene'><%- ctx.uploadable.suggestion.scene %></p>
        <% } %>
        <% if (ctx.uploadable.suggestion.tags.length) { %>
            <ul class='suggested-tags-list'>
                <% for (let [index, tag] of ctx.uploadable.suggestion.tags.entries()) { %>
                    <li>
                        <label class='suggested-tag<%= tag.unsure ? " unsure" : "" %>'
                            title='<%- tag.exists ? tag.category : "This tag does not exist yet" %><%- tag.unsure ? "; the tagger was not sure" : "" %>'>
                            <input type='checkbox' name='suggested-tag' data-index='<%- index %>'/>
                            <span class='<%- tag.className %>'><%- tag.name %></span><% if (!tag.exists) { %><span class='suggested-tag-note'>new</span><% } %>
                        </label>
                    </li>
                <% } %>
            </ul>
            <p class='suggestion-hint'>Tags marked &#10003; are added when this post is uploaded; click a tag to drop it or take it. Dashed ones are guesses.</p>
        <% } else { %>
            <span class='suggestion-status'>The tagger found nothing to suggest.</span>
        <% } %>
        <% if (ctx.uploadable.suggestion.wanted.length) { %>
            <p class='suggestion-hint'>No tag exists for: <%- ctx.uploadable.suggestion.wanted.join('; ') %></p>
        <% } %>
    <% } %>
</div>
